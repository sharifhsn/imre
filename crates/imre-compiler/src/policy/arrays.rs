//! Prove a literal list has a private, fixed-size lifetime within one word
//! frame. Every reference must be the receiver of an implemented operation.
//! An extra use (including a move or a call argument) invalidates the plan.

use super::words::word_operator;
use crate::ir::{self, Builtin, Expr, ExprKind, Function, ItemOrder, Node, Statement, Type};

// Keep the extra native stack footprint to at most one KiB per eligible frame.
const MAX_ITEMS: usize = 128;

pub(crate) fn receiver(expr: &Expr) -> Option<usize> {
    match expr.kind {
        ExprKind::Local(slot) if expr.ty == Type::ListInt => Some(slot),
        _ => None,
    }
}

/// Return the slot lengths, indexed like the function's locals. An empty
/// vector means this frame needs no private storage.
pub(super) fn fixed(f: &Function) -> Option<Vec<usize>> {
    if !f.locals.contains(&Type::ListInt) {
        return Some(Vec::new());
    }
    let (mut reads, writes) = f.local_uses();
    let mut sizes = vec![0; f.locals.len()];
    let mut budget = MAX_ITEMS;
    let mut origins = 0usize;
    for statement in &f.body {
        if let Statement::Assign(slot, value) = statement
            && f.locals[*slot] == Type::ListInt
        {
            let ExprKind::List(items) = &value.kind else {
                return None;
            };
            if writes[*slot] != 1 || items.is_empty() || items.iter().any(|e| e.ty != Type::Int) {
                return None;
            }
            budget = budget.checked_sub(items.len())?;
            sizes[*slot] = items.len();
            origins += 1;
        }
    }
    // No parameter, branch-local definition, unhandled mutation or synthetic
    // iterator slot can accidentally be assigned a raw list layout.
    if f.locals
        .iter()
        .enumerate()
        .any(|(slot, ty)| *ty == Type::ListInt && sizes[slot] == 0)
    {
        return None;
    }
    let ok = ir::all_nodes(&f.body, &mut |node, _| {
        let list = match node {
            Node::Expression(e) if e.ty == Type::ListInt && matches!(e.kind, ExprKind::List(_)) => {
                if origins == 0 {
                    return false;
                }
                origins -= 1;
                return true;
            }
            Node::Expression(Expr {
                kind: ExprKind::Builtin(op, args),
                ty: Type::Int,
            }) => match (op, args.as_slice()) {
                (Builtin::Len, [list]) => list,
                (
                    Builtin::ListGet(_)
                    | Builtin::ListGetStable(_)
                    | Builtin::ListGetBounded { .. }
                    | Builtin::SequenceGetInBounds,
                    [list, index],
                ) if index.ty == Type::Int => list,
                _ => return true,
            },
            Node::Statement(Statement::SetItem(ItemOrder::Assignment, list, index, rhs))
                if index.ty == Type::Int && rhs.ty == Type::Int =>
            {
                list
            }
            Node::Statement(Statement::AugmentItem(list, index, op, rhs))
                if index.ty == Type::Int && rhs.ty == Type::Int && word_operator(*op) =>
            {
                list
            }
            _ => return true,
        };
        if let Some(slot) = receiver(list) {
            reads[slot] -= 1;
        }
        true
    });
    (ok && origins == 0
        && sizes
            .iter()
            .enumerate()
            .all(|(slot, &len)| len == 0 || reads[slot] == 0))
    .then_some(sizes)
}

#[cfg(test)]
mod tests {
    fn selected(body: &str) -> bool {
        let source =
            format!("def probe(n: int) -> int:\n    a = [n, n+1]\n    {body}\nprint(probe(1))\n");
        let g = crate::modules::SourceGraph::single(&source).unwrap();
        let mut module = crate::frontend::lower(&g).unwrap();
        module.policy.integers = crate::policy::IntegerSemantics::Wrap64;
        module.policy.normalize(&mut module);
        super::super::words::WordFunctions::select(&module, false).contains(0)
    }

    #[test]
    fn reads_and_updates_stay_private() {
        assert!(selected(
            "a[-1] += n\n    a[0] = a[n]\n    return len(a) + a[0]"
        ));
    }

    #[test]
    fn an_alias_resize_or_rebinding_prevents_the_layout() {
        assert!(!selected("b = a\n    return b[n]"));
        assert!(!selected("a.append(n)\n    return a[n]"));
        assert!(!selected("a = [n]\n    return a[0]"));
        assert!(!selected("return int(bool(a))"));
    }
}
