//! Select a native signed-word calling convention on the final typed IR.
//!
//! Only scalar frames admitted by the same closure proof can exchange
//! untagged words. The usual entry point remains available to callbacks,
//! adapters and separately emitted code. No raw word is ever an owned Value.
use crate::ir::{
    self, Binary, Builtin, Compare, Expr, ExprKind, Function, Module, Node, Statement, Type,
};
use ruff_python_ast::UnaryOp;
#[derive(Default)]
pub(crate) struct WordFunctions(Vec<bool>);

impl WordFunctions {
    pub(crate) fn select(module: &Module, plain: bool) -> Self {
        if plain || !module.policy.wraps_integers() {
            return Self::default();
        }
        let n = module.functions.len();
        let mut eligible = vec![true; n];
        let mut callers = vec![Vec::new(); n];
        let mut rejected = Vec::new();
        for (id, f) in module.functions.iter().enumerate() {
            if module.recursive_functions.contains(&id)
                || !matches!(f.returns, Type::Int | Type::Bool)
                || f.params.iter().any(|&slot| f.locals[slot] != Type::Int)
                || !f
                    .locals
                    .iter()
                    .all(|ty| matches!(ty, Type::Int | Type::Bool))
                || !closed_body(f, |callee| callers[callee].push(id))
            {
                eligible[id] = false;
                rejected.push(id);
            }
        }
        // Reject transitive callers too, regardless of definition order.
        // The module entry is never a word frame.
        while let Some(id) = rejected.pop() {
            for &caller in &callers[id] {
                if std::mem::take(&mut eligible[caller]) {
                    rejected.push(caller);
                }
            }
        }
        Self(eligible)
    }

    pub(crate) fn contains(&self, id: usize) -> bool {
        self.0.get(id).copied().unwrap_or(false)
    }
}

fn closed_body(f: &Function, mut calls: impl FnMut(usize)) -> bool {
    ir::all_nodes(&f.body, &mut |node, _| {
        let Node::Expression(expr) = node else {
            if let Node::Statement(Statement::Return(value)) = node {
                return value.ty == f.returns;
            }
            if let Node::Statement(Statement::For { args, .. }) = node {
                return args.iter().all(|expr| expr.ty == Type::Int);
            }
            if let Node::Statement(Statement::Assign(slot, value)) = node {
                return value.ty == f.locals[*slot];
            }
            return matches!(
                node,
                Node::Statement(
                    Statement::Move(..)
                        | Statement::Scope { .. }
                        | Statement::If(..)
                        | Statement::While(..)
                        | Statement::Break
                        | Statement::Continue
                        | Statement::Exhaust
                        | Statement::Clear(_)
                )
            );
        };
        match (&expr.kind, expr.ty) {
            (ExprKind::Bool(_), Type::Bool) | (ExprKind::None, Type::None) => true,
            (ExprKind::Compare(values, ops), Type::Bool) => {
                !ops.is_empty()
                    && values.iter().all(|v| v.ty == Type::Int)
                    && ops.iter().all(|&op| Compare::from_operator(op).is_some())
            }
            (ExprKind::Boolean(_, values), Type::Bool) => !values.is_empty(),
            (ExprKind::Unary(UnaryOp::Not, _), Type::Bool) => true,
            (ExprKind::Builtin(Builtin::Bool, args), Type::Bool) => {
                matches!(args.as_slice(),[x] if x.ty==Type::Int)
            }
            (ExprKind::Int(n), Type::Int) => n.parse::<i64>().is_ok(),
            (ExprKind::Local(_), Type::Int | Type::Bool) => true,
            (ExprKind::Unary(UnaryOp::Invert | UnaryOp::USub | UnaryOp::UAdd, x), Type::Int) => {
                x.ty == Type::Int
            }
            (ExprKind::Binary(op, a, b, ..), Type::Int) => word_operation(*op, a, b),
            (ExprKind::Conditional(_, yes, no), Type::Int) => {
                yes.ty == Type::Int && no.ty == Type::Int
            }
            (
                ExprKind::Builtin(Builtin::Abs | Builtin::IntHash | Builtin::Int(_), args),
                Type::Int,
            ) => matches!(args.as_slice(),[x] if x.ty==Type::Int),
            (ExprKind::Builtin(Builtin::IntegerPower, args), Type::Int) => {
                matches!(args.as_slice(),[x,y,tail @ ..] if x.ty==Type::Int && y.ty==Type::Int && tail.iter().all(|e|matches!(e.kind,ExprKind::None)))
            }
            (ExprKind::Call(id, args), Type::Int | Type::Bool)
                if args.values.iter().all(|x| x.ty == Type::Int) =>
            {
                calls(*id);
                true
            }
            _ => false,
        }
    })
}

pub(crate) fn word_operation(op: Binary, left: &Expr, right: &Expr) -> bool {
    left.ty == Type::Int && right.ty == Type::Int && word_operator(op)
}

pub(super) fn word_operator(op: Binary) -> bool {
    matches!(
        op,
        Binary::Wrap64(_)
            | Binary::Add
            | Binary::Subtract
            | Binary::Multiply
            | Binary::LeftShift
            | Binary::RightShift
            | Binary::FloorDivide
            | Binary::Modulo
            | Binary::BitAnd
            | Binary::BitOr
            | Binary::BitXor
    )
}
