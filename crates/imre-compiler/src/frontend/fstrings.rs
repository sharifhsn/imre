//! Lower f-strings and literal format templates in Python evaluation order.
use super::*;

mod template;

#[derive(Default)]
struct Parts {
    literals: String,
    values: Vec<Expr>,
}

impl Parts {
    fn flush(&mut self) {
        if !self.literals.is_empty() {
            self.values
                .push(unpacking::string(std::mem::take(&mut self.literals)));
        }
    }

    fn finish(mut self) -> Expr {
        self.flush();
        match self.values.len() {
            0 => unpacking::string(""),
            1 => self.values.pop().unwrap(),
            _ => Expr {
                ty: Type::Str,
                kind: ExprKind::Builtin(Builtin::FormatJoin, self.values),
            },
        }
    }
}

/// Literal bytes templates support one exact bytes insertion and escaped percents.
pub(super) fn bytes_interpolation(template: Expr, value: Expr) -> Option<Expr> {
    let ExprKind::Bytes(template) = template.kind else {
        return None;
    };
    if value.ty != Type::Bytes {
        return None;
    }
    let mut prefix = None;
    let mut text = Vec::new();
    let mut bytes = template.into_iter();
    while let Some(byte) = bytes.next() {
        if byte != b'%' {
            text.push(byte);
        } else {
            match bytes.next()? {
                b'%' => text.push(b'%'),
                b's' | b'b' if prefix.is_none() => prefix = Some(std::mem::take(&mut text)),
                _ => return None,
            }
        }
    }
    let literal = |bytes| Expr {
        ty: Type::Bytes,
        kind: ExprKind::Bytes(bytes),
    };
    Some(Expr {
        ty: Type::Bytes,
        kind: ExprKind::Builtin(
            Builtin::BytesInterpolate,
            vec![literal(prefix?), value, literal(text)],
        ),
    })
}

pub(super) enum FieldValue {
    Formatted(Expr),
    Operand(Expr),
}

impl Checker<'_> {
    fn fstring_field(
        &mut self,
        field: ast::InterpolatedElement<'_>,
        raw: bool,
    ) -> Result<Expr, String> {
        let conversion = if field.conversion() == ast::ConversionFlag::None
            && field.debug_text().is_some()
            && field.format_spec().is_none()
        {
            ast::ConversionFlag::Repr
        } else {
            field.conversion()
        };
        let value = match self.prepare_field(field, conversion)? {
            FieldValue::Formatted(text) => text,
            FieldValue::Operand(mut value) => {
                if let Some(flag) = conversion.to_char() {
                    value = self.field_conversion(value, flag, &field)?;
                }
                let operands = match &field.format_spec() {
                    Some(elements) => {
                        let mut spec = Parts::default();
                        self.fstring_elements(&mut spec, elements.elements(), raw)?;
                        vec![value, spec.finish()]
                    }
                    None => vec![value],
                };
                let spec = operands.get(1).map_or(Type::Str, |spec| spec.ty);
                let op = self.field_format(field, operands[0].ty, spec)?;
                Expr {
                    ty: Type::Str,
                    kind: ExprKind::Builtin(op, operands),
                }
            }
        };
        Ok(value)
    }

    fn fstring_elements(
        &mut self,
        parts: &mut Parts,
        elements: ast::NodeList<'_, ast::kind::InterpolatedStringElement>,
        raw: bool,
    ) -> Result<(), String> {
        for element in elements {
            match element.classify() {
                ast::InterpolatedStringElementKind::Literal(lit) => {
                    if !raw {
                        check_string_escapes(lit.value(), lit.range(), self.source)?;
                    }
                    parts.literals.push_str(lit.value());
                }
                ast::InterpolatedStringElementKind::Interpolation(field) => {
                    if let Some(debug) = &field.debug_text() {
                        parts.literals.push_str(debug.leading());
                        parts.literals.push_str(debug.expression());
                        parts.literals.push_str(debug.trailing());
                    }
                    parts.flush();
                    parts.values.push(self.fstring_field(field, raw)?);
                }
            }
        }
        Ok(())
    }

    /// Adjacent literals share their constant; a lone field keeps its formatted object.
    pub(super) fn fstring(&mut self, value: ast::ExprFString<'_>) -> Result<Expr, String> {
        let mut parts = Parts::default();
        for part in value.value().iter() {
            match part {
                ast::FStringPartView::Literal(lit) => {
                    check_string_literal(lit, self.source)?;
                    parts.literals.push_str(&lit);
                }
                ast::FStringPartView::FString(f) => self.fstring_elements(
                    &mut parts,
                    f.elements(),
                    matches!(
                        f.flags().prefix(),
                        ast::str_prefix::FStringPrefix::Raw { .. }
                    ),
                )?,
            }
        }
        Ok(parts.finish())
    }

    fn field_format(
        &mut self,
        field: ast::InterpolatedElement<'_>,
        value: Type,
        spec: Type,
    ) -> Result<Builtin, String> {
        if spec == Type::Str {
            if value.is_format_scalar() {
                return Ok(Builtin::FormatField(Default::default()));
            }
            if self.inherits_object_format(value)
                && let Some(methods) = self.field_repr_methods(value, &field)?
            {
                self.calls.extend(&methods);
                return Ok(Builtin::FormatField(ir::FieldFormat {
                    repr_methods: methods,
                    origin: matches!(value, Type::Optional(_))
                        .then(|| Box::new(self.fixed_origin(field.range(), None))),
                }));
            }
        }
        Err(self.unsupported_builtin("this f-string field", &field))
    }

    fn inherits_object_format(&self, ty: Type) -> bool {
        // None also inherits object.__format__, so a nullable operand is eligible
        // when its present value inherits the same method.
        let ty = self.types.payload(ty).unwrap_or(ty);
        matches!(ty, Type::None | Type::ListInt | Type::List(_)) || self.types.is_plain_tuple(ty)
    }

    /// The native str service calls repr on members. Each possible override must
    /// have its actual checked body in the concrete record's display descriptor.
    pub(super) fn field_repr_methods(
        &self,
        root: Type,
        at: &impl Ranged,
    ) -> Result<Option<Box<[usize]>>, String> {
        let mut pending = vec![root];
        let mut seen = HashSet::new();
        let mut methods = Vec::new();
        while let Some(ty) = pending.pop() {
            if !seen.insert(ty) {
                continue;
            }
            if let Type::Class(id) = ty {
                for layout in self.classes.declarations.concrete_layouts(id) {
                    self.require_protocol(layout, "__repr__", at)?;
                    // An exact base or sibling can still use its own default
                    // descriptor even when a derived record overrides repr.
                    if dataclass_values::can_format_concrete(
                        Type::Class(layout),
                        self.types,
                        self.classes,
                    ) {
                        continue;
                    }
                    let Some(method) = self.field_repr_method(layout) else {
                        return Ok(None);
                    };
                    methods.push(method);
                }
            } else if self.inherits_object_format(ty)
                || matches!(ty, Type::Optional(_))
                || self.types.sequence_union_element(ty).is_some()
                || self.types.var_tuple_element(ty).is_some()
            {
                pending.extend(self.types.children(ty));
            } else if !ty.is_format_scalar() && !matches!(ty, Type::StrLiteral(_)) {
                return Ok(None);
            }
        }
        methods.sort_unstable();
        methods.dedup();
        Ok(Some(methods.into_boxed_slice()))
    }

    fn field_repr_method(&self, layout: usize) -> Option<usize> {
        if self.types.is_value_struct(Type::Class(layout)) {
            return None;
        }
        let (owner, definition) = self.classes.repr_override(layout)?;
        let method = self.classes.methods[layout].get("__repr__")?;
        let context = method.method?;
        let class = &self.classes.declarations.definitions[context.class];
        if method.asynchronous
            || context.kind(self.classes.declarations) != crate::classes::MethodKind::Instance
            || class.method_origins[context.index] != owner
            || class.methods[context.index].range() != definition.range()
        {
            return None;
        }
        Some(method.id)
    }

    fn field_conversion(
        &self,
        value: Expr,
        flag: char,
        field: &impl Ranged,
    ) -> Result<Expr, String> {
        let op = match flag {
            's' if value.ty == Type::Str => return Ok(value),
            'r' | 'a' if matches!(value.ty, Type::PythonAst(_)) => {
                Builtin::PythonAst(imre_ast::python_ast::AstOp::Repr)
            }
            's' if value.ty.is_format_scalar()
                || matches!(value.ty, Type::StrLiteral(_) | Type::None) =>
            {
                Builtin::Str(None)
            }
            's' | 'r' | 'a' if self.types.format_sequence(value.ty) => Builtin::Repr,
            'r' | 'a' if self.has_builtin_repr(value.ty) => Builtin::Repr,
            's' if matches!(
                value.ty,
                Type::ListInt | Type::List(_) | Type::Dict(_) | Type::Tuple(_)
            ) && self.has_builtin_repr(value.ty) =>
            {
                Builtin::Repr
            }
            _ => {
                return Err(error(
                    self.source,
                    field,
                    &format!(
                        "cannot compile !{flag} conversion of {} in this f-string field",
                        value.ty
                    ),
                ));
            }
        };
        let shown = Expr {
            ty: Type::Str,
            kind: ExprKind::Builtin(op, vec![value]),
        };
        Ok(if flag == 'a' {
            Expr {
                ty: Type::Str,
                kind: ExprKind::Builtin(Builtin::AsciiEscape, vec![shown]),
            }
        } else {
            shown
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dynamic_spec_keeps_the_following_list_contract() {
        let root = tempfile::tempdir().unwrap();
        let app = root.path().join("app.py");
        let source = "def render(number: int, spec: str) -> str:
    return f'{number:{spec}}'

values: list[int] = [3]
print(render(8, input()))
values.append(True)
print(values)
";
        std::fs::write(&app, source).unwrap();
        let error = crate::check_file(&app, None).unwrap_err();
        assert!(
            error.contains("app.py:6:15") && error.contains("expected int, got bool"),
            "{error}"
        );
        std::fs::write(&app, source.replace("append(True)", "append(4)")).unwrap();
        crate::check_file(&app, None).unwrap();
    }

    #[test]
    fn dynamic_scalar_spec_keeps_the_fixed_float_sibling() {
        let source = "def fixed(ratio: float) -> str:
    return f'{ratio:.2f}'

def render(text: str, width: str) -> str:
    return f'{text!a:{width}}'

print(fixed(2.75), render('é', input()))
";
        let graph = SourceGraph::single(source).unwrap();
        let module = super::super::lower(&graph).unwrap();
        let mut fixed = false;
        let mut field = false;
        for function in module.functions.iter().chain([&module.entry]) {
            ir::walk_expressions(&function.body, &mut |expr| match expr.kind {
                ExprKind::Builtin(Builtin::FloatFormat { .. }, _) => fixed = true,
                ExprKind::Builtin(Builtin::FormatField(_), _) => field = true,
                _ => {}
            });
        }
        assert!(fixed && field);
        let options = crate::CompileOptions::default();
        crate::check(source).unwrap();
        crate::compile(source, &options).unwrap();

        let directory = tempfile::tempdir().unwrap();
        let app = directory.path().join("app.py");
        for (ty, argument, operation) in [
            ("bytes", "b'ok'", "call ptr @imre_format_scalar(i32 8,"),
            ("list[int]", "[7]", "call ptr @imre_format_object("),
            (
                "list[int] | None",
                "None",
                "call ptr @imre_format_object(i32 260,",
            ),
            (
                "list[int] | None",
                "[17, 19]",
                "call ptr @imre_format_object(i32 260,",
            ),
            (
                "tuple[int, str]",
                "(7, 'word')",
                "call ptr @imre_format_object(",
            ),
        ] {
            let source = format!(
                "def render(data: {ty}, spec: str) -> str:\n    return f'{{data:{{spec}}}}'\n\nprint(render({argument}, input()))\n"
            );
            std::fs::write(&app, &source).unwrap();
            crate::check(&source).unwrap();
            crate::check_file(&app, None).unwrap();
            for llvm in [
                crate::compile(&source, &options).unwrap(),
                crate::compile_file(&app, None, &options).unwrap().llvm_ir,
            ] {
                assert_eq!(llvm.matches(operation).count(), 1);
                let field_frame = llvm.lines().any(|line| {
                    line.contains("call ptr @imre_exception_at_frame(ptr null,")
                        && line.ends_with("i32 2, i32 13, i32 13, i32 26)")
                });
                assert_eq!(field_frame, ty == "list[int] | None");
            }
        }

        let unsupported = "def render(data: int | None, spec: str) -> str:
    return f'{data:{spec}}'

print(render(None, input()))
";
        std::fs::write(&app, unsupported).unwrap();
        let message = "2:14: Imre: this f-string field has no fixed native implementation";
        for error in [
            crate::check(unsupported).unwrap_err(),
            crate::compile(unsupported, &options).unwrap_err(),
            crate::check_file(&app, None).unwrap_err(),
            crate::compile_file(&app, None, &options).err().unwrap(),
        ] {
            assert!(error.contains(message), "{error}");
        }
    }

    #[test]
    fn field_member_repr_checks_initializer_reads() {
        let directory = tempfile::tempdir().unwrap();
        let app = directory.path().join("app.py");
        std::fs::write(&app, "from provider import printed\nprint(printed)\n").unwrap();
        std::fs::write(
            directory.path().join("provider.py"),
            "class Member:
    def __repr__(self) -> str:
        return label

def show(value: Member, spec: str) -> str:
    return f'{[value]:{spec}}'

printed: str = show(Member(), '')
label: str = input()
",
        )
        .unwrap();
        let error = crate::check_file(&app, None).unwrap_err();
        assert!(
            error.lines().next().unwrap().ends_with(
                "provider.py:8:1: Imre: this statement may read \"label\" before its module assignment runs"
            ),
            "{error}"
        );
    }
}
