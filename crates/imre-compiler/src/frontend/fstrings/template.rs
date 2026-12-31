//! Literal str.format templates use the native Formatter scanner and f-string fields.
use super::*;
use imre_ast::format_grammar::{self, Key};

/// None selects manual numbering. Keyword fields leave this state unchanged.
fn argument(
    name: &str,
    next: &mut Option<usize>,
    args: &ast::Arguments,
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
                    .keywords
                    .iter()
                    .position(|kw| kw.arg.as_deref() == Some(name))
                    .map(|i| args.args.len() + i)
                    .ok_or_else(|| ("KeyError", name.to_owned()));
            }
        }
    };
    if index < args.args.len() {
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
        call: &ast::ExprCall,
    ) -> Result<Expr, String> {
        let args = &call.arguments;
        let mut scope = calls::ArgumentScope::default();
        let mut values = Vec::with_capacity(args.len());
        for node in args
            .args
            .iter()
            .chain(args.keywords.iter().map(|kw| &kw.value))
        {
            let value = self.expr(node)?;
            values.push(scope.hold(self, value));
        }
        scope.clear.reverse();
        let result = self.literal_fields(template, call, &values, &mut Some(0), false)?;
        Ok(scope.finish(result))
    }

    /// A nested width or precision shares the outer call's saved arguments
    /// and numbering cursor. Render the converted value before its spec.
    fn literal_fields(
        &mut self,
        template: &str,
        call: &ast::ExprCall,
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
            if name.contains(['.', '[']) {
                return Err(error(
                    self.source,
                    call,
                    "str.format does not support attribute or item access in fields",
                ));
            }
            let index = match argument(name, next, &call.arguments) {
                Ok(i) => i,
                Err((kind, message)) => {
                    parts.values.push(raise(kind, message));
                    break;
                }
            };
            let mut value = Self::string_value(values[index].clone());
            if self.types.format_sequence(value.ty)
                && row.conversion.is_none()
                && row.spec.as_ref().is_none_or(|s| s.is_empty())
            {
                value = self.field_conversion(value, 's', call)?;
            } else if !value.ty.is_format_scalar()
                && !(self.types.format_sequence(value.ty) && row.conversion.is_some())
            {
                return Err(error(
                    self.source,
                    call,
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
                value = self.field_conversion(value, flag, call)?;
            }
            let spec = row.spec.map_or("", |span| &template[span]);
            if spec.contains(['{', '}']) {
                if nested {
                    return Err(error(
                        self.source,
                        call,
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
        for template in ["'{0} {1:02x} {0}'", "'{0:{1}}'", "'{:{}}'"] {
            let changed = source.replace("'{0} {1:02x} {0}'", template);
            let llvm = crate::compile(&changed, &crate::CompileOptions::default()).unwrap();
            assert!(!llvm.contains("call ptr @imre_str_format"));
        }
        for (template, message) in [
            ("word", "requires a literal template"),
            ("'{0[1]}'", "attribute or item access"),
            ("'{0:{1[2]}}'", "attribute or item access"),
            ("'{0:{1:{0}}}'", "one level of nested fields"),
        ] {
            let changed = source.replace("'{0} {1:02x} {0}'", template);
            let error = crate::check(&changed).unwrap_err();
            assert!(error.contains(message), "{error}");
        }
    }
}
