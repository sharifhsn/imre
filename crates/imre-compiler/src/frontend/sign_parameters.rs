//! Direct calls may pass an exact integer sign to a float parameter whose
//! observable uses are exclusively comparisons with literal integer zero.

use super::*;
use ruff_python_ast::visitor::{Visitor, walk_expr, walk_stmt};

pub(crate) fn only_compares_zero(body: ast::Suite<'_>, parameter: &str) -> bool {
    let mut reads = Reads {
        parameter,
        compared: false,
        other: false,
    };
    for statement in body {
        reads.visit_stmt(statement);
        if reads.other {
            return false;
        }
    }
    reads.compared && !narrowing::assigned_names(body).contains(parameter)
}

struct Reads<'a> {
    parameter: &'a str,
    compared: bool,
    other: bool,
}

impl<'a> Visitor<'a> for Reads<'_> {
    fn visit_stmt(&mut self, stmt: ast::Stmt<'a>) {
        if let ast::StmtKind::FunctionDef(nested) = stmt.classify() {
            self.other |= comprehensions::function_reads(nested).contains(self.parameter);
            self.visit_parameters(nested.parameters());
        } else {
            walk_stmt(self, stmt.classify());
        }
    }

    fn visit_expr(&mut self, expr: ast::Expr<'a>) {
        if let ast::ExprKind::Compare(test) = expr.classify()
            && matches!(
                test.ops().as_array(),
                Some([ast::CmpOp::Eq
                    | ast::CmpOp::NotEq
                    | ast::CmpOp::Lt
                    | ast::CmpOp::LtE
                    | ast::CmpOp::Gt
                    | ast::CmpOp::GtE])
            )
            && let Some(
                [
                    ast::ExprKind::Name(name),
                    ast::ExprKind::NumberLiteral(number),
                ]
                | [
                    ast::ExprKind::NumberLiteral(number),
                    ast::ExprKind::Name(name),
                ],
            ) = imre_ast::expr_pair(test.operands())
            && name.id() == self.parameter
            && matches!(&number.value(), ast::Number::Int(value) if value.as_i64() == Some(0))
        {
            self.compared = true;
            return;
        }
        match expr.classify() {
            ast::ExprKind::Name(name) => self.other |= name.id() == self.parameter,
            ast::ExprKind::Lambda(_)
            | ast::ExprKind::Generator(_)
            | ast::ExprKind::ListComp(_)
            | ast::ExprKind::SetComp(_)
            | ast::ExprKind::DictComp(_) => {
                self.other |= function_scope::expression_reads(expr).contains(self.parameter);
            }
            _ => walk_expr(self, expr.classify()),
        }
    }
}

impl Checker<'_> {
    pub(super) fn direct_argument(
        &mut self,
        argument: ast::Expr<'_>,
        ty: Type,
        sign_only: bool,
    ) -> Result<Expr, String> {
        calls::Supplied::Source(argument).checked(self, ty, sign_only, None)
    }

    pub(super) fn direct_value(
        &self,
        value: Expr,
        argument: ast::Expr<'_>,
        ty: Type,
        sign_only: bool,
    ) -> Result<Expr, String> {
        if sign_only && value.ty == Type::Int {
            Ok(Expr {
                ty: Type::Float,
                kind: ExprKind::Builtin(Builtin::IntSignAsFloat, vec![value]),
            })
        } else {
            self.coerce(value, ty, &argument)
        }
    }
}

impl Checker<'_> {
    /// Evaluate both operands before handling nullable integers at the addition.
    pub(super) fn nullable_int_sum(&mut self, left: Expr, right: Expr) -> Expr {
        let mut scope = calls::ArgumentScope::default();
        let left = scope.hold(self, left);
        let right = scope.hold(self, right);
        let integer = |v: &Expr| {
            if v.ty == Type::Int {
                v.clone()
            } else {
                Expr {
                    ty: Type::Int,
                    kind: ExprKind::Unwrap(Box::new(v.clone())),
                }
            }
        };
        fn if_none(v: &Expr, absent: impl FnOnce() -> Expr, present: Expr) -> Expr {
            if v.ty == Type::Int {
                present
            } else {
                let test = Expr {
                    ty: Type::Bool,
                    kind: ExprKind::Builtin(Builtin::IsNone, vec![v.clone()]),
                };
                Expr {
                    ty: Type::Int,
                    kind: ExprKind::Conditional(
                        Box::new(test),
                        Box::new(absent()),
                        Box::new(present),
                    ),
                }
            }
        }
        let error = |l, r| {
            calls::type_error(
                Type::Int,
                Vec::new(),
                format!("unsupported operand type(s) for +: '{l}' and '{r}'"),
            )
        };
        let sum = Expr {
            ty: Type::Int,
            kind: ExprKind::Binary(
                Binary::Add,
                Box::new(integer(&left)),
                Box::new(integer(&right)),
                None,
            ),
        };
        let absent = || {
            if_none(
                &right,
                || error("NoneType", "NoneType"),
                error("NoneType", "int"),
            )
        };
        let present = if_none(&right, || error("int", "NoneType"), sum);
        scope.finish(if_none(&left, absent, present))
    }
}
