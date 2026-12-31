//! Keep the source and byte spans when a temporary split list is only counted and indexed.
use super::*;
use crate::ir::{Compare, Function, Node, all_nodes, rewrite_statements};

/// A field may escape even when the split list cannot. Don't share any
/// fields if an object identity test or an external call can observe them.
pub(crate) fn no_identity_observers(module: &Module) -> bool {
    module.functions.iter().chain([&module.entry]).all(|f| {
        all_nodes(&f.body, &mut |node, _| {
            !matches!(
                node,
                Node::Expression(Expr {
                    kind: ExprKind::Builtin(
                        Builtin::NominalIdentity
                            | Builtin::PointerIdentity
                            | Builtin::BaseObjectRepr
                            | Builtin::DefaultRecordRepr
                            | Builtin::WeakProxyNew
                            | Builtin::ExceptionFieldIdentity { .. }
                            | Builtin::ObjectRecordIdentity { .. }
                            | Builtin::ExceptionTupleIdentity
                            | Builtin::ExtensionCall { .. },
                        _
                    ),
                    ..
                })
            )
        })
    })
}

/// Private lists that need slices or repeated projections cannot use the
/// offset cursor. Each read must project a value or create a fresh slice.
pub(super) fn private_splits(f: &mut Function, reads: &[usize], writes: &[usize]) {
    let mut projections = vec![0; reads.len()];
    walk_expressions(&f.body, &mut |value| {
        if let ExprKind::Builtin(Builtin::Len | Builtin::ListGet(_) | Builtin::Slice, args) =
            &value.kind
            && let ExprKind::Local(i) = args[0].kind
        {
            projections[i] += 1;
        }
    });
    rewrite_statements(&mut f.body, &mut |stmt| {
        if let Statement::Assign(slot, value) = stmt
            && writes[*slot] == 1
            && reads[*slot] >= 2
            && reads[*slot] == projections[*slot]
            && value.byte_split().is_some()
            && let ExprKind::Builtin(
                Builtin::Text(crate::ir::TextOperation::Split { private, .. }),
                _,
            ) = &mut value.kind
        {
            *private = true;
        }
    });
}

pub(super) fn projection(value: &Expr) -> Option<(usize, Option<u8>)> {
    let ExprKind::Builtin(op, args) = &value.kind else {
        return None;
    };
    let (source, index) = match (op, args.as_slice()) {
        (Builtin::Len, [source]) => (source, None),
        (
            Builtin::ListGet(_),
            [
                source,
                Expr {
                    kind: ExprKind::Int(n),
                    ..
                },
            ],
        ) if value.ty == Type::Str => {
            let index = n.parse::<u8>().ok()?;
            if index >= 16 {
                return None;
            }
            (source, Some(index))
        }
        _ => return None,
    };
    let ExprKind::Local(slot) = source.kind else {
        return None;
    };
    Some((slot, index))
}

/// A count capped above a literal preserves every ordering comparison with it.
/// All other length consumers require the exact count.
fn length_needed(parent: Option<&Expr>) -> u8 {
    if let Some(ExprKind::Compare(values, ops)) = parent.map(|p| &p.kind)
        && let ([left, right], [op]) = (values.as_slice(), ops.as_slice())
        && Compare::from_operator(*op).is_some()
        && let (ExprKind::Int(n), _) | (_, ExprKind::Int(n)) = (&left.kind, &right.kind)
        && let Ok(n) = n.parse::<u8>()
    {
        n.saturating_add(1)
    } else {
        u8::MAX
    }
}

/// Repeated integer parses and set probes can consume the span directly. Keep the materialized
/// list for loops that would keep allocating strings for ordinary reads.
fn borrowable_only(stmt: &Statement, slot: usize) -> bool {
    all_nodes(std::slice::from_ref(stmt), &mut |node, parent| {
        if let Node::Expression(value) = node
            && matches!(projection(value), Some((source, Some(_))) if source == slot)
        {
            return matches!(
                parent.map(|e| &e.kind),
                Some(ExprKind::Builtin(
                    Builtin::SetContains | Builtin::SetAdd | Builtin::Int(_),
                    _
                ))
            );
        }
        true
    })
}

fn uses(following: &[Statement], slot: usize, reusable: bool) -> (usize, u16, u8) {
    let mut seen = 0_u16;
    let mut count = 0;
    let mut length = 0;
    for stmt in following {
        let mut found = 0;
        let safe = all_nodes(std::slice::from_ref(stmt), &mut |node, parent| {
            let value = match node {
                Node::Statement(Statement::Assign(target, _)) => return *target != slot,
                Node::Statement(Statement::Clear(target)) => return reusable && *target != slot,
                Node::Statement(Statement::Scope { clear, .. }) => {
                    return reusable && !clear.contains(&slot);
                }
                Node::Statement(s @ (Statement::While(..) | Statement::For { .. })) => {
                    return reusable && borrowable_only(s, slot);
                }
                Node::Statement(
                    Statement::IterNext { .. }
                    | Statement::Exhaust
                    | Statement::Break
                    | Statement::Continue,
                ) => return reusable,
                Node::Statement(
                    Statement::Return(_)
                    | Statement::Expr(_)
                    | Statement::If(..)
                    | Statement::Raise(_),
                ) => return true,
                Node::Statement(_) => return false,
                Node::Expression(value) => value,
            };
            if let Some((read, index)) = projection(value)
                && read == slot
            {
                if let Some(index) = index {
                    let bit = 1 << index;
                    if seen & bit != 0
                        && !(reusable
                            && matches!(
                                parent.map(|e| &e.kind),
                                Some(ExprKind::Builtin(Builtin::SetContains | Builtin::Int(_), _))
                            ))
                    {
                        return false;
                    }
                    seen |= bit;
                } else {
                    length = length.max(length_needed(parent));
                }
                found += 1;
            }
            !matches!(&value.kind, ExprKind::Scope { clear, .. } if !reusable || clear.contains(&slot))
        });
        if !safe {
            break;
        }
        count += found;
    }
    (count, seen, length)
}

/// Require every binding to produce a split and every use to follow its own producer.
pub(super) fn specialize(f: &mut Function, reads: &[usize], writes: &[usize], reusable: bool) {
    #[derive(Clone, Default)]
    struct Uses {
        reads: usize,
        writes: usize,
        mask: u16,
        length: u8,
    }
    let mut uses_by_slot = vec![Uses::default(); reads.len()];
    // Fixed unpacks release the private list before binding their targets and
    // again on scope exit. Both resets release a string just as well. The
    // projection scan stops at either boundary, excluding reads after a reset.
    crate::ir::walk_statements(&f.body, &mut |stmt| match stmt {
        Statement::Clear(slot) => uses_by_slot[*slot].writes += 1,
        Statement::Scope { clear, .. } => {
            for &slot in clear {
                uses_by_slot[slot].writes += 1;
            }
        }
        _ => {}
    });
    super::capture(&mut f.body, &mut |slot, value, following| {
        if !split(value) && value.byte_split().is_none() {
            return None;
        }
        let (count, mask, length) = uses(following, slot, reusable);
        let entry = &mut uses_by_slot[slot];
        entry.writes += 1;
        entry.reads += count;
        entry.mask |= mask;
        entry.length = entry.length.max(length);
        None
    });
    for (slot, entry) in uses_by_slot.iter_mut().enumerate() {
        if entry.writes != writes[slot] || entry.reads != reads[slot] {
            entry.mask = 0;
        }
    }
    if !uses_by_slot.iter().any(|entry| entry.mask != 0) {
        return;
    }
    rewrite_statements(&mut f.body, &mut |stmt| {
        if let Statement::Assign(slot, value) = stmt
            && uses_by_slot[*slot].mask != 0
            && (split(value) || value.byte_split().is_some())
        {
            let byte = value.byte_split().map(|(_, byte)| byte);
            let ExprKind::Builtin(op, args) = &mut value.kind else {
                unreachable!()
            };
            args.truncate(1);
            let fields = 16 - uses_by_slot[*slot].mask.leading_zeros() as u8;
            *op = Builtin::SplitTextSource {
                fields,
                byte,
                // A split with one field can return the stripped owner itself.
                strip: if reusable {
                    args[0].take_ascii_strip()
                } else {
                    None
                },
                count_all: uses_by_slot[*slot].length > fields,
            };
            value.ty = Type::Str;
            f.locals[*slot] = Type::Str;
        }
    });
    walk_expressions_mut(&mut f.body, &mut |value| {
        if let Some((slot, index)) = projection(value)
            && uses_by_slot[slot].mask != 0
        {
            let op = match (index, &mut value.kind) {
                (None, _) => Builtin::SplitTextLen,
                (Some(index), ExprKind::Builtin(Builtin::ListGet(origin), _)) => {
                    Builtin::SplitTextField(index, origin.take())
                }
                _ => unreachable!("indexed projections use a checked list read"),
            };
            value.kind = ExprKind::Builtin(op, vec![Expr::local(slot, Type::Str)]);
        }
    });
}
