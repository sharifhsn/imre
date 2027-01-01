//! Numeric protocol annotations constrain operations, not storage.
//! Preserve the concrete input until a conversion is actually requested.

use super::*;

/// A structural input has no fixed layout. Let call-site inference fill
/// the slot just as it does for other open inputs. Restrict the rest of
/// the annotation to sealed scalars so an unknown or shadowed spelling
/// cannot silently erase a different contract.
pub(super) fn structural_input(
    graph: &SourceGraph,
    module: ModuleId,
    annotation: ast::Expr<'_>,
) -> bool {
    fn classify(graph: &SourceGraph, module: ModuleId, expr: ast::Expr<'_>) -> Option<bool> {
        match expr.classify() {
            ast::ExprKind::BinOp(b) if b.op() == ast::Operator::BitOr => {
                let left = classify(graph, module, b.left())?;
                let right = classify(graph, module, b.right())?;
                Some(left || right)
            }
            ast::ExprKind::NoneLiteral(_) => Some(false),
            _ if matches!(
                graph.resolve_type(module, expr),
                Some(Binding::Intrinsic(Intrinsic::Declaration(
                    "typing.SupportsInt" | "typing.SupportsIndex" | "typing.SupportsFloat"
                )))
            ) =>
            {
                Some(true)
            }
            _ if ["int", "float", "bool", "str", "bytes"]
                .into_iter()
                .any(|name| graph.reads_builtin(module, expr, name)) =>
            {
                Some(false)
            }
            _ => None,
        }
    }
    classify(graph, module, annotation) == Some(true)
}

impl Checker<'_> {
    /// Only the selected receiver runs its conversion. As in CPython,
    /// __index__ is a fallback for an absent primary slot, never a retry
    /// for a slot that raised or returned a different type.
    pub(super) fn convert_record_number(
        &mut self,
        id: usize,
        receiver: Expr,
        call: ast::ExprCall<'_>,
        target: Type,
    ) -> Result<Expr, String> {
        if self.classes.has_concrete_subclasses(id) {
            return self.dispatch_record(id, receiver, &call, |checker, class, value| {
                checker.exact_record_number(class, value, call, target)
            });
        }
        self.exact_record_number(id, receiver, call, target)
    }

    fn exact_record_number(
        &mut self,
        class: usize,
        receiver: Expr,
        call: ast::ExprCall<'_>,
        target: Type,
    ) -> Result<Expr, String> {
        let method = if target == Type::Int {
            "__int__"
        } else {
            "__float__"
        };
        self.require_protocol(class, method, &call)?;
        if self.classes.methods[class].contains_key(method) {
            let value = self.record_slot(class, receiver, method, &[], &call)?;
            if value.ty == target {
                return Ok(value);
            }
            if matches!(value.ty, Type::Bool | Type::IntEnum(_)) && target == Type::Int {
                return Err(error(
                    self.source,
                    &call,
                    "__int__ returning an integer subclass requires Python's deprecation warning",
                ));
            }
            let name = match value.ty {
                Type::Str | Type::StrLiteral(_) => "str",
                Type::Int => "int",
                Type::Float => "float",
                Type::Bool => "bool",
                Type::None => "NoneType",
                Type::Bytes => "bytes",
                _ => {
                    return Err(error(
                        self.source,
                        &call,
                        "numeric conversion needs a known result type",
                    ));
                }
            };
            let message = if target == Type::Int {
                format!("__int__ returned non-int (type {name})")
            } else {
                format!("__float__ returned non-float (type {name})")
            };
            return Ok(expandtabs::type_error_after(target, vec![value], message));
        }
        self.require_protocol(class, "__index__", &call)?;
        if !self.classes.methods[class].contains_key("__index__") {
            return Err(
                self.unsupported_builtin(if target == Type::Int { "int" } else { "float" }, &call)
            );
        }
        let value = self.exact_index(class, receiver, call.func())?;
        if target == Type::Int {
            return Ok(value);
        }
        let args = vec![value];
        let op = self.checked_builtin_call(Builtin::Float, call, &args);
        Ok(Expr {
            ty: Type::Float,
            kind: ExprKind::Builtin(op, args),
        })
    }
}
