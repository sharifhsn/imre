//! Literal str.format templates use the native Formatter scanner and f-string fields.
use super::*;
use imre_ast::format_grammar::{self, Key};

/// None selects manual numbering. Keyword fields leave this state unchanged.
fn argument(
    name: &str,
    next: &mut Option<usize>,
    args: ast::Arguments<'_>,
) -> StdResult<usize, (&'static str, String)> {
    let index = if name.is_empty() {
        let Some(index) = next else {
            return Err((
                "ValueError",
                "cannot switch from manual field specification to automatic field numbering".into(),
            ));
        };
        *index += 1;
        *index - 1
    } else {
        let (field, _) = format_grammar::first(name).map_err(|s| ("ValueError", s.to_owned()))?;
        match field {
            Key::Integer(index) => {
                if next.is_some_and(|n| n > 0) {
                    let message = "cannot switch from automatic field numbering to manual field specification";
                    return Err(("ValueError", message.to_owned()));
                }
                *next = None;
                index
            }
            Key::Text(_) => {
                return args
                    .keywords()
                    .iter()
                    .position(|kw| kw.arg().as_deref() == Some(name))
                    .map(|i| args.args().len() + i)
                    .ok_or_else(|| ("KeyError", name.to_owned()));
            }
        }
    };
    if index < args.args().len() {
        Ok(index)
    } else {
        Err((
            "IndexError",
            format!("Replacement index {index} out of range for positional args tuple"),
        ))
    }
}

/// An earlier field conversion or argument may itself raise. Keep template
/// errors at the field where Python discovers them.
fn raise(kind: &str, message: impl Into<String>) -> Expr {
    let exception = Expr {
        ty: Type::Exception,
        kind: ExprKind::Exception {
            kind: exception_kind(kind).unwrap(),
            message: Some(Box::new(unpacking::string(message))),
        },
    };
    Expr {
        ty: Type::Str,
        kind: ExprKind::Builtin(Builtin::RaiseException, vec![exception]),
    }
}

impl Checker<'_> {
    pub(in crate::frontend) fn literal_format(
        &mut self,
        template: &str,
        call: ast::ExprCall<'_>,
    ) -> Result<Expr, String> {
        let args = &call.arguments();
        let mut scope = calls::ArgumentScope::default();
        let mut values = Vec::with_capacity(args.len());
        for node in args
            .args()
            .iter()
            .chain(args.keywords().iter().map(|kw| kw.value()))
        {
            let value = self.expr(node)?;
            values.push(scope.hold(self, value));
        }
        scope.clear.reverse();
        let result = self.literal_fields(template, call, &values, &mut Some(0), false)?;
        Ok(scope.finish(result))
    }

    /// Formatting first binds every positional and named argument. Walk
    /// selectors on the saved value in order, before converting the result
    /// or evaluating a nested format specifier.
    fn format_attribute(
        &mut self,
        value: Expr,
        name: &str,
        site: ast::Expr<'_>,
    ) -> Result<Expr, String> {
        let site = records::member_site(site, name);
        let attribute = site.root();
        if value.ty == Type::BuiltinClass
            && matches!(name, "__name__" | "__module__" | "__qualname__")
        {
            return Ok(Self::class_name_part(value, attribute));
        }
        if let Type::Class(class) = value.ty {
            if name == "__class__" {
                return self.instance_class(class, value, attribute);
            }
            for layout in self.classes.declarations.concrete_layouts(class) {
                let record = &self.classes.declarations.definitions[layout];
                if !self.graph.modules[record.definition.module].is_python_source()
                    || self
                        .classes
                        .source_method(layout, "__getattribute__")
                        .is_some()
                    || record.static_bindings.contains_key("__getattribute__")
                {
                    return Err(error(
                        self.source,
                        &attribute,
                        "format fields require ordinary record lookup",
                    ));
                }
                // Literal selectors have no source attribute node in the
                // reachability graph. Request any property they actually use.
                self.require_protocol(layout, name, &attribute)?;
            }
            let owner = match self.record_member(value, attribute)? {
                std::ops::ControlFlow::Break(value) => return Ok(value),
                std::ops::ControlFlow::Continue(owner) => owner,
            };
            let (owner, field, ty) = self.field_value(attribute, owner)?;
            return Ok(self.loaded_field(attribute, owner, field, ty));
        }
        Err(error(
            self.source,
            &attribute,
            "format attribute lookup requires a known class or record",
        ))
    }

    fn format_item(
        &mut self,
        value: Expr,
        key: Key,
        name: &str,
        site: ast::Expr<'_>,
    ) -> Result<Expr, String> {
        if let Some((expected, ty)) = self.types.plain_dict(value.ty) {
            let key = match key {
                Key::Text(range) if expected == Type::Str => unpacking::string(&name[range]),
                Key::Integer(n) if expected == Type::Int => Expr::integer(n),
                _ => {
                    return Err(error(
                        self.source,
                        &site,
                        "format key must match the dictionary key type",
                    ));
                }
            };
            return Ok(Expr {
                ty,
                kind: ExprKind::Builtin(Builtin::DictGet, vec![value, key]),
            });
        }
        let Key::Integer(n) = key else {
            return Err(error(
                self.source,
                &site,
                "format sequence indices must be integers",
            ));
        };
        let index = Expr::integer(n);
        if let Some(item) = self.types.sequence_union_element(value.ty) {
            let mut scope = calls::ArgumentScope::default();
            let owner = scope.hold(self, value);
            let result = self.sequence_read(&owner, item, Some((&index, None)));
            return Ok(scope.finish(result));
        }
        let (ty, operation) = if value.ty == Type::Str {
            (Type::Str, Builtin::StringGet)
        } else if matches!(value.ty, Type::Bytes | Type::ByteArray) {
            (Type::Int, Builtin::BytesGet)
        } else if let Some(ty) = self.types.element(value.ty) {
            (ty, Builtin::ListGet(None))
        } else if let Some(ty) = self.types.var_tuple_element(value.ty) {
            (ty, Builtin::TupleIndex)
        } else if self.types.is_plain_tuple(value.ty)
            && let Some(fields) = self.types.fields(value.ty)
        {
            let Some(&ty) = fields.get(n) else {
                return Ok(self.evaluated_receiver(
                    Some(value),
                    raise("IndexError", "tuple index out of range"),
                ));
            };
            return Ok(Expr {
                ty,
                kind: ExprKind::Field(Box::new(value), n),
            });
        } else {
            return Err(error(
                self.source,
                &site,
                "format item access requires a typed sequence or dictionary",
            ));
        };
        Ok(Expr {
            ty,
            kind: ExprKind::Builtin(operation, vec![value, index]),
        })
    }

    /// A nested width or precision shares the outer call's saved arguments
    /// and numbering cursor. Render the converted value before its spec.
    fn literal_fields(
        &mut self,
        template: &str,
        call: ast::ExprCall<'_>,
        values: &[Expr],
        next: &mut Option<usize>,
        nested: bool,
    ) -> Result<Expr, String> {
        let mut parts = Parts::default();
        let mut pos = 0;
        loop {
            let row = match format_grammar::markup(template, &mut pos) {
                Ok(Some(row)) => row,
                Ok(None) => break,
                Err(message) => {
                    parts.values.push(raise("ValueError", message));
                    break;
                }
            };
            parts.literals.push_str(&template[row.literal]);
            let Some(field) = row.field else { continue };
            parts.flush();
            let name = &template[field];
            let mut cursor = name.find(['.', '[']).unwrap_or(name.len());
            let index = match argument(&name[..cursor], next, call.arguments()) {
                Ok(i) => i,
                Err((kind, message)) => {
                    parts.values.push(raise(kind, message));
                    break;
                }
            };
            let mut value = Self::string_value(values[index].clone());
            if cursor < name.len() {
                let args = &call.arguments();
                let site = args
                    .args()
                    .get(index)
                    .unwrap_or_else(|| args.keywords().at(index - args.args().len()).value());
                loop {
                    match format_grammar::field(name, &mut cursor) {
                        Ok(None) => break,
                        Ok(Some((true, Key::Text(span)))) => {
                            value = self.format_attribute(value, &name[span], site)?;
                        }
                        Ok(Some((false, key))) => {
                            value = self.format_item(value, key, name, site)?;
                        }
                        Ok(Some((true, Key::Integer(_)))) => {
                            unreachable!("attribute names are text")
                        }
                        Err(message) => {
                            parts.values.push(
                                self.evaluated_receiver(Some(value), raise("ValueError", message)),
                            );
                            return Ok(parts.finish());
                        }
                    }
                    value = Self::string_value(value);
                }
            }
            if self.types.format_sequence(value.ty)
                && row.conversion.is_none()
                && row.spec.as_ref().is_none_or(|s| s.is_empty())
            {
                value = self.field_conversion(value, 's', &call)?;
            } else if !value.ty.is_format_scalar()
                && !(self.types.format_sequence(value.ty) && row.conversion.is_some())
            {
                return Err(error(
                    self.source,
                    &call,
                    "literal str.format fields require scalar values or supported sequence conversions",
                ));
            }
            if let Some(flag) = row.conversion {
                let flag = template[flag].chars().next().unwrap();
                if !matches!(flag, 's' | 'r' | 'a') {
                    let label = if flag.is_ascii_graphic() {
                        flag.to_string()
                    } else {
                        format!("\\x{:x}", u32::from(flag))
                    };
                    parts.values.push(raise(
                        "ValueError",
                        format!("Unknown conversion specifier {label}"),
                    ));
                    break;
                }
                value = self.field_conversion(value, flag, &call)?;
            }
            let spec = row.spec.map_or("", |span| &template[span]);
            if spec.contains(['{', '}']) {
                if nested {
                    return Err(error(
                        self.source,
                        &call,
                        "str.format supports one level of nested fields",
                    ));
                }
                let spec = self.literal_fields(spec, call, values, next, true)?;
                parts.values.push(Expr {
                    ty: Type::Str,
                    kind: ExprKind::Builtin(
                        Builtin::FormatField(Default::default()),
                        vec![value, spec],
                    ),
                });
            } else {
                parts
                    .values
                    .push(self.literal_format_value(value, spec, call)?);
            }
        }
        Ok(parts.finish())
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn literal_templates_need_no_runtime_parser() {
        let source =
            "def label(word: str, n: int) -> str:\n    return '{0} {1:02x} {0}'.format(word, n)\n";
        for template in [
            "'{0} {1:02x} {0}'",
            "'{0:{1}}'",
            "'{:{}}'",
            "'{0[1]}'",
            "'{0:{0[1]}}'",
        ] {
            let changed = source.replace("'{0} {1:02x} {0}'", template);
            let llvm = crate::compile(&changed, &crate::CompileOptions::default()).unwrap();
            assert!(!llvm.contains("call ptr @imre_str_format"));
        }
        for (template, message) in [
            ("word", "requires a literal template"),
            ("'{0[missing]}'", "format sequence indices"),
            ("'{0:{1[2]}}'", "format item access"),
            ("'{0:{1:{0}}}'", "one level of nested fields"),
        ] {
            let changed = source.replace("'{0} {1:02x} {0}'", template);
            let error = crate::check(&changed).unwrap_err();
            assert!(error.contains(message), "{error}");
        }
    }
}
