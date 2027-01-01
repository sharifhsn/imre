//! Sealed POSIX readiness operations for integer file descriptors.
use super::*;
use crate::ir::{ProcessOperation, Readiness};
use ruff_python_ast::CmpOp;

fn op(operation: Readiness, ty: Type, args: Vec<Expr>) -> Expr {
    Expr {
        ty,
        kind: ExprKind::Builtin(
            Builtin::process(ProcessOperation::Readiness(operation)),
            args,
        ),
    }
}

impl Checker<'_> {
    /// Clamp integer selector timeouts before conversion: even a huge negative
    /// number is an immediate wait, while a positive overflow remains an error.
    pub(super) fn selector_seconds(&mut self, value: Expr) -> Expr {
        if !matches!(value.ty, Type::Int | Type::Bool) {
            return value;
        }
        let mut scope = calls::ArgumentScope::default();
        let value = if value.ty == Type::Bool {
            Expr {
                ty: Type::Int,
                kind: ExprKind::Builtin(Builtin::Int(None), vec![value]),
            }
        } else {
            value
        };
        let value = scope.hold(self, value);
        let positive = Expr {
            ty: Type::Bool,
            kind: ExprKind::Compare(vec![value.clone(), Expr::integer(0)], vec![CmpOp::Gt]),
        };
        let seconds = Expr {
            ty: Type::Float,
            kind: ExprKind::Builtin(Builtin::Float(None), vec![value]),
        };
        let zero = Expr {
            ty: Type::Float,
            kind: ExprKind::Float(0.0),
        };
        scope.finish(Expr {
            ty: Type::Float,
            kind: ExprKind::Conditional(Box::new(positive), Box::new(seconds), Box::new(zero)),
        })
    }

    fn readiness_timeout(&mut self, arg: Option<ast::Expr<'_>>) -> Result<Expr, String> {
        let Some(arg) = arg else {
            return Ok(Expr::none());
        };
        let value = self.expr(arg)?;
        if !matches!(
            self.types.payload(value.ty).unwrap_or(value.ty),
            Type::None | Type::Int | Type::Bool | Type::Float | Type::Str | Type::Bytes
        ) {
            return Err(error(
                self.source,
                &arg,
                "readiness timeout needs a number or None",
            ));
        }
        Ok(value)
    }

    pub(super) fn readiness_call(
        &mut self,
        call: ast::ExprCall<'_>,
        operation: Readiness,
    ) -> Result<Expr, String> {
        self.reject_builtin_keywords(call)?;
        let args = call.arguments().args();
        match (operation, args) {
            (Readiness::New, items0) if let Some([]) = items0.as_array() => {
                Ok(op(operation, Type::Poll, vec![]))
            }
            (Readiness::Select, items0)
                if let Some(([r, w, x], _)) = items0.split_first_chunk()
                    && args.len() <= 4 =>
            {
                let args = vec![
                    self.expr_expected(r, Type::ListInt)?,
                    self.expr_expected(w, Type::ListInt)?,
                    self.expr_expected(x, Type::ListInt)?,
                    self.readiness_timeout(args.get(3))?,
                ];
                Ok(op(
                    operation,
                    self.types.tuple(vec![Type::ListInt; 3]),
                    args,
                ))
            }
            _ => Err(error(
                self.source,
                &call,
                "expected poll() or select(rlist, wlist, xlist[, timeout])",
            )),
        }
    }

    pub(super) fn poll_method(
        &mut self,
        receiver: Expr,
        attr: ast::ExprAttribute<'_>,
        call: ast::ExprCall<'_>,
    ) -> Result<Expr, String> {
        use Readiness::*;
        self.reject_builtin_keywords(call)?;
        let supplied = call.arguments().args();
        let mut args = vec![receiver];
        let (operation, returns) = match (attr.attr().as_str(), supplied.len()) {
            ("poll", 0 | 1) => {
                args.push(self.readiness_timeout(supplied.first())?);
                let pair = self.types.tuple(vec![Type::Int, Type::Int]);
                (Poll, self.types.list(pair))
            }
            ("register", 1 | 2) | ("modify", 2) | ("unregister", 1) => {
                let fd = supplied.at(0);
                args.push(self.expr_expected(fd, Type::Int)?);
                if let Some(mask) = supplied.get(1) {
                    args.push(self.expr_expected(mask, Type::Int)?);
                }
                (
                    match attr.attr().as_str() {
                        "register" => Register,
                        "modify" => Modify,
                        _ => Unregister,
                    },
                    Type::None,
                )
            }
            _ => {
                return Err(error(
                    self.source,
                    &call,
                    "expected poll.register(fd[, mask]), modify(fd, mask), unregister(fd), or poll([timeout])",
                ));
            }
        };
        Ok(op(operation, returns, args))
    }
}
