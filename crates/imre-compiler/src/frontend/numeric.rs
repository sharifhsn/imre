//! Track the allocation's element type through byte views. A C caller can
//! then read a double matrix and write float scores without aliasing them.
use super::*;
use crate::modules::SourceModule;
use ir::{FloatWidth, NumericOp};

fn width(format: ast::Expr<'_>) -> Option<FloatWidth> {
    match format.as_string_literal_expr()?.value().to_str() {
        "f" => Some(FloatWidth::Single),
        "d" => Some(FloatWidth::Double),
        _ => None,
    }
}

impl Checker<'_> {
    pub(super) fn float_array(&mut self, call: ast::ExprCall<'_>) -> Result<Expr, String> {
        let (Some([format, values]), Some([])) = (
            &call.arguments().args().as_array(),
            &call.arguments().keywords().as_array(),
        ) else {
            return Err(error(
                self.source,
                &call,
                "native array requires a typecode and a list of floats",
            ));
        };
        let width = width(*format).ok_or_else(|| {
            error(
                self.source,
                format,
                "native array requires the literal typecode 'f' or 'd'",
            )
        })?;
        Ok(Expr {
            ty: Type::FloatArray(Some(width)),
            kind: ExprKind::Builtin(
                Builtin::Numeric(NumericOp::Array),
                vec![
                    self.expr_expected(*format, Type::Str)?,
                    self.expr_expected(*values, self.types.list(Type::Float))?,
                ],
            ),
        })
    }

    pub(super) fn numeric_method(
        &mut self,
        receiver: Expr,
        name: &str,
        call: ast::ExprCall<'_>,
    ) -> Result<Expr, String> {
        let ty = receiver.ty;
        let (args, keywords) = (&call.arguments().args(), &call.arguments().keywords());
        if let ("tobytes", Some([]), Some([])) = (name, args.as_array(), keywords.as_array()) {
            return Ok(Expr {
                ty: Type::Bytes,
                kind: ExprKind::Builtin(Builtin::Numeric(NumericOp::ToBytes), vec![receiver]),
            });
        }
        let (Type::FloatView(backing) | Type::ByteView(backing), "cast", Some(([format], rest))) =
            (ty, name, args.split_first_chunk())
        else {
            return Err(self.unsupported_builtin(&format!("{ty}.{name}"), &call));
        };
        let shape = match (rest, keywords) {
            (items0, items1)
                if let Some([]) = items0.as_array()
                    && let Some([]) = items1.as_array() =>
            {
                None
            }
            (items0, items1)
                if let Some([shape]) = items0.as_array()
                    && let Some([]) = items1.as_array() =>
            {
                Some(shape)
            }
            (items0, items1)
                if let Some([]) = items0.as_array()
                    && let Some([kw]) = items1.as_array()
                    && kw.arg().as_deref() == Some("shape") =>
            {
                Some(kw.value())
            }
            _ => {
                return Err(error(
                    self.source,
                    &call,
                    "cast expects a format and an optional shape list",
                ));
            }
        };
        let ty = if let Some(width) = width(format) {
            if backing != Some(width) {
                return Err(error(
                    self.source,
                    &format,
                    "numeric cast must match the statically known backing array typecode",
                ));
            }
            Type::FloatView(backing)
        } else if format
            .as_string_literal_expr()
            .is_some_and(|s| s.value().to_str() == "B")
        {
            Type::ByteView(backing)
        } else {
            return Err(error(
                self.source,
                &format,
                "native cast requires the literal format 'B', 'f' or 'd'",
            ));
        };
        let mut args = vec![receiver, self.expr_expected(format, Type::Str)?];
        if let Some(shape) = shape {
            args.push(self.expr_expected(shape, Type::ListInt)?);
        }
        Ok(Expr {
            ty,
            kind: ExprKind::Builtin(Builtin::Numeric(NumericOp::Cast), args),
        })
    }
}

pub(super) fn is_buffer(ty: Type) -> bool {
    matches!(
        ty,
        Type::FloatArray(_) | Type::FloatView(_) | Type::ByteView(_)
    )
}

pub(super) fn validate(function: &ir::Function, module: &SourceModule) -> StdResult<(), Report> {
    let mut error = None;
    ir::all_nodes(&function.body, &mut |node, parent| {
        error = unsupported_use(&node, parent);
        error.is_none()
    });
    match error {
        None => Ok(()),
        Some(message) => Err(Report::plain(message)
            .with_path(&module.path)
            .classified(Kind::UnsupportedRepresentation)),
    }
}

/// Generic object operations assume their operands implement such protocols
/// as rich comparison. Keep buffers out of them, including indirectly through
/// a tuple, list or record field.
fn unsupported_use(node: &ir::Node<'_>, parent: Option<&Expr>) -> Option<String> {
    let (ty, usage) = match node {
        ir::Node::Expression(value) if is_buffer(value.ty) => {
            let usage = match &parent?.kind {
                ExprKind::Builtin(
                    Builtin::Numeric(_)
                    | Builtin::RecordView
                    | Builtin::NominalIdentity
                    | Builtin::GlobalSet(_)
                    | Builtin::ExtensionCall { .. },
                    _,
                )
                | ExprKind::Call(..)
                | ExprKind::Conditional(..)
                | ExprKind::Scope { .. }
                | ExprKind::Bind(..) => return None,
                ExprKind::Compare(..) => "value comparison",
                ExprKind::Tuple(_)
                | ExprKind::List(_)
                | ExprKind::Set { .. }
                | ExprKind::Dict(_) => "storage in a container",
                ExprKind::Builtin(Builtin::Bool, _) | ExprKind::BooleanValue(..) => {
                    "truth testing (use len)"
                }
                _ => "this operation",
            };
            (value.ty, usage)
        }
        ir::Node::Statement(Statement::Assign(..) | Statement::Expr(_) | Statement::Return(_))
        | ir::Node::Expression(_) => return None,
        ir::Node::Statement(stmt) => {
            let mut ty = None;
            stmt.operands(|expr| {
                if is_buffer(expr.ty) {
                    ty = Some(expr.ty);
                }
            });
            (ty?, "this statement")
        }
    };
    Some(format!("native {ty} does not support {usage}"))
}

#[cfg(test)]
mod tests {
    use crate::{CompileOptions, compile};

    #[test]
    fn an_annotated_buffer_can_be_indexed_without_copying() {
        let ir = compile(
            r#"
from array import array

def last(values: array[float]) -> float:
    return values[-1]

print(last(array("f", [0.25, 1.0])))
"#,
            &CompileOptions::default(),
        )
        .unwrap();
        assert!(ir.contains("call double @imre_float_array_get("));
        assert!(!ir.contains("call ptr @imre_numeric_tobytes("));
    }

    #[test]
    fn a_view_parameter_cannot_assert_an_unknown_backing_precision() {
        let error = compile(
            r#"
from array import array

def reshape(raw: memoryview[int]) -> memoryview[float]:
    return raw.cast("d", [1, 2])

print(len(reshape(memoryview(array("f", [0.0] * 4)).cast("B"))))
"#,
            &CompileOptions::default(),
        )
        .unwrap_err();
        assert!(error.contains("backing array typecode"), "{error}");
    }
}
