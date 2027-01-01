//! A terminating length guard fixes the storage shape of tuple(list). Between
//! the guard and construction, only checked scalar element replacement is
//! admitted; a resize, aliasing call or rebinding loses the proof.

use super::*;
use ruff_python_ast::UnaryOp;

#[derive(Clone, Copy)]
pub(super) struct Guard {
    slot: usize,
    width: usize,
    element: Type,
}

#[derive(Clone, Copy)]
pub(super) struct Call {
    pub(super) at: TextRange,
    guard: Guard,
}

impl Checker<'_> {
    pub(super) fn list_length_guard(&self, statement: ast::Stmt<'_>) -> Option<Guard> {
        let ast::StmtKind::If(branch) = statement.classify() else {
            return None;
        };
        if !branch.elif_else_clauses().is_empty()
            || !matches!(
                branch.body().last().map(|node| node.classify()),
                Some(
                    ast::StmtKind::Raise(_)
                        | ast::StmtKind::Return(_)
                        | ast::StmtKind::Continue(_)
                        | ast::StmtKind::Break(_)
                )
            )
        {
            return None;
        }
        let ast::ExprKind::Compare(test) = branch.test().classify() else {
            return None;
        };
        let (Some([ast::CmpOp::NotEq]), Some([left, right])) =
            (test.ops().as_array(), test.operands().as_array())
        else {
            return None;
        };
        let (call, number) = match (left.classify(), right.classify()) {
            (ast::ExprKind::Call(call), ast::ExprKind::NumberLiteral(n))
            | (ast::ExprKind::NumberLiteral(n), ast::ExprKind::Call(call)) => (call, n),
            _ => return None,
        };
        if !self.unshadowed_builtin(call.func(), "len") || !call.arguments().keywords().is_empty() {
            return None;
        }
        let Some([ast::ExprKind::Name(name)]) = call
            .arguments()
            .args()
            .as_array()
            .map(|nodes| nodes.map(|node| node.classify()))
        else {
            return None;
        };
        let ast::Number::Int(width) = &number.value() else {
            return None;
        };
        let width = width
            .to_string()
            .parse::<usize>()
            .ok()
            .filter(|&n| n <= 64)?;
        let slot = *self.names.get(name.id())?;
        let element = self.types.element(self.locals[slot])?;
        if !matches!(
            element,
            Type::Int | Type::Bool | Type::Float | Type::Str | Type::Bytes
        ) {
            return None;
        }
        Some(Guard {
            slot,
            width,
            element,
        })
    }

    pub(super) fn guarded_tuple(&self, statement: ast::Stmt<'_>, guard: Guard) -> Option<Call> {
        let value = match statement.classify() {
            ast::StmtKind::Assign(a) => &a.value(),
            ast::StmtKind::AnnAssign(a) => &a.value()?,
            ast::StmtKind::Return(r) => &r.value()?,
            ast::StmtKind::Expr(stmt) => &match stmt.value().classify() {
                ast::ExprKind::Yield(y) => y.value()?,
                _ => return None,
            },
            _ => return None,
        };
        let mut call = value.as_call_expr()?;
        if self.resolve(call.func()) == Some(Binding::Intrinsic(Intrinsic::Cast))
            && call.arguments().keywords().is_empty()
        {
            let Some((ast::ExprKind::StringLiteral(_), val)) = call
                .arguments()
                .args()
                .as_array()
                .map(|[node0, node1]| (node0.classify(), node1))
            else {
                return None;
            };
            call = val.as_call_expr()?;
        }
        if !self.unshadowed_builtin(call.func(), "tuple") || !call.arguments().keywords().is_empty()
        {
            return None;
        }
        let Some([ast::ExprKind::Name(name)]) = call
            .arguments()
            .args()
            .as_array()
            .map(|nodes| nodes.map(|node| node.classify()))
        else {
            return None;
        };
        (self.names.get(name.id()) == Some(&guard.slot)).then_some(Call {
            at: call.range(),
            guard,
        })
    }

    pub(super) fn materialize_fixed_tuple(&self, call: Call) -> Expr {
        let Guard {
            slot,
            width,
            element,
        } = call.guard;
        let values = (0..width)
            .map(|index| Expr {
                ty: element,
                kind: ExprKind::Builtin(
                    Builtin::ListGet(None),
                    vec![self.local(slot), Expr::integer(index)],
                ),
            })
            .collect();
        Expr {
            ty: self.types.tuple(vec![element; width]),
            kind: ExprKind::Tuple(values),
        }
    }
}

pub(super) fn preserves(guard: Guard, statements: &[Statement]) -> bool {
    if !matches!(statements, [Statement::SetItem(_, receiver, _, _)] if matches!(receiver.kind, ExprKind::Local(slot) if slot == guard.slot))
    {
        return false;
    }
    let mut pure = true;
    ir::walk_expressions(statements, &mut |expr| {
        pure &= match &expr.kind {
            ExprKind::Int(_) | ExprKind::Float(_) | ExprKind::Bool(_) | ExprKind::Str(_) | ExprKind::Bytes(_) | ExprKind::None | ExprKind::Local(_) | ExprKind::Binary(..) | ExprKind::Unary(UnaryOp::USub, _) => true,
            ExprKind::Builtin(b,args) => b.contract(args).preserves_list_storage(),
            ExprKind::Scope { body, clear, .. } => !clear.contains(&guard.slot)
                && body.iter().all(|s| matches!(s, Statement::Assign(slot, _) | Statement::Clear(slot) if *slot != guard.slot)),
            _ => false,
        };
    });
    pure
}
