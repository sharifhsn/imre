//! Reuse the entry already located by a dictionary key iterator.

use super::Checker;
use crate::ir::{self, Builtin, ExprKind, Node, Statement, Type};

impl Checker<'_> {
    /// Pull the value along with the key only if the entire body preserves
    /// the original dictionary and loop binding. This also covers backedges.
    pub(super) fn fuse_dictionary_reads(&mut self, scope: &mut Statement) {
        if let Statement::Scope { body, clear } = scope
            && let [
                Statement::Assign(cursor, input),
                Statement::While(running, steps, otherwise),
            ] = body.as_mut_slice()
            && matches!(running.kind, ExprKind::Bool(true))
            && otherwise.is_empty()
            && let ExprKind::Builtin(Builtin::DictIter(items), args) = &mut input.kind
            && !*items
            && let [dict] = args.as_slice()
            && let ExprKind::Local(source) = dict.kind
            && let [
                Statement::IterNext {
                    iterator,
                    key,
                    value,
                    ready,
                    ..
                },
                Statement::If(test, yes, no),
                Statement::Assign(target, pulled),
                Statement::Clear(cleared),
                suite @ ..,
            ] = steps.as_mut_slice()
            && iterator == cursor
            && value.is_none()
            && matches!(test.kind, ExprKind::Local(i) if i == *ready)
            && yes.is_empty()
            && matches!(no.as_slice(), [Statement::Exhaust])
            && matches!(pulled.kind, ExprKind::Local(i) if i == *key && i == *cleared)
            && let Some((Type::Str, item)) = self.types.plain_dict(dict.ty)
            && source != *target
        {
            let entry = (source, *target);
            if !can_reuse_value(suite, entry, &self.locals) {
                return;
            }
            let slot = self.hidden(item);
            *items = true;
            *value = Some(slot);
            clear.push(slot);
            ir::walk_expressions_mut(suite, &mut |e| {
                if e.subscripted_dict_locals() == Some(entry) {
                    debug_assert_eq!(e.ty, item);
                    *e = self.local(slot);
                }
            });
        }
    }
}

/// Require an unconditional read so filtered-out rows don't pay for an
/// extra retain. Operations can still raise and stay in source order.
fn can_reuse_value(suite: &[Statement], entry: (usize, usize), locals: &[Type]) -> bool {
    let (dict, key) = entry;
    let mut used = false;
    for stmt in suite {
        let unconditional = !matches!(stmt, Statement::If(..));
        if !ir::all_nodes(std::slice::from_ref(stmt), &mut |node, _| match node {
            // Only overwrite scalars. Releasing a suspended frame could run cleanup.
            Node::Statement(Statement::Assign(i, _)) => {
                *i != dict && *i != key && locals[*i].is_format_scalar()
            }
            Node::Statement(Statement::If(..) | Statement::Expr(_)) => true,
            Node::Statement(_) => false,
            Node::Expression(e) => match &e.kind {
                ExprKind::Builtin(Builtin::DictGet, args) => {
                    used |= unconditional && e.subscripted_dict_locals() == Some(entry);
                    args[1].ty.is_format_scalar()
                }
                ExprKind::Builtin(Builtin::DictContains, args) => args[0].ty.is_format_scalar(),
                ExprKind::Builtin(
                    Builtin::Bool | Builtin::Str(_) | Builtin::Print | Builtin::FormatJoin,
                    args,
                ) => args.iter().all(|arg| arg.ty.is_format_scalar()),
                ExprKind::Binary(_, a, b, ..) => a.ty.is_format_scalar() && b.ty.is_format_scalar(),
                // Appending to a list cannot replace an entry in a dictionary.
                ExprKind::Builtin(Builtin::Append, _)
                | ExprKind::Tuple(_)
                | ExprKind::Local(_)
                | ExprKind::Str(_)
                | ExprKind::Bytes(_)
                | ExprKind::Int(_)
                | ExprKind::Bool(_)
                | ExprKind::Float(_) => true,
                _ => false,
            },
        }) {
            return false;
        }
    }
    used
}

#[cfg(test)]
mod tests {
    use crate::{CompileOptions, compile};

    #[test]
    fn iterate_values_only_across_inert_operations_and_stable_loop_bindings() {
        let src = "def render(d: dict[str, int], other: dict[str, int], weights: dict[str, float]) -> None:\n    for k in d:\n        weight = 0.0\n        if k in weights:\n            weight = weights[k]\n        print(k + str(weight) + str(d[k]))\n";
        for (source, plain_native, items) in [
            (src.to_owned(), false, true),
            (src.to_owned(), true, false),
            (format!("{src}        d = other\n"), false, false),
            (
                src.replace("print(k", "other[k] = 9\n        print(k"),
                false,
                false,
            ),
            (
                src.replace("print(k", "k = 'other'\n        print(k"),
                false,
                false,
            ),
            (
                src.replace("str(weight)", "str(other.pop(k))"),
                false,
                false,
            ),
        ] {
            let options = CompileOptions {
                plain_native,
                ..Default::default()
            };
            let llvm = compile(&source, &options).unwrap();
            assert_eq!(
                llvm.contains("ptr %mapping_key_word, ptr %mapping_value_word)"),
                items,
                "{source}"
            );
        }
    }
}
