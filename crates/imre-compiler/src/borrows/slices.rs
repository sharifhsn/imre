//! Forward an unobserved suffix of a stable list to its indexed consumer.
use super::{Targets, private, summaries, written};
use crate::ir::{self, Builtin, Expr, ExprKind, Module, Statement, Type};
use ruff_python_ast::CmpOp;

/// A source slice holds its own snapshot of the list's elements. Preserve that
/// copy whenever a call or another thread could change the source list. Compute
/// the call graph summaries only for modules with a candidate.
pub(crate) fn specialize(module: &mut Module, targets: &Targets) {
    if !module.source_frames.is_empty() {
        return;
    }
    let candidates: Vec<_> = module
        .functions
        .iter()
        .enumerate()
        .flat_map(|(id, f)| {
            f.body.iter().enumerate().filter_map(move |(i, statement)| {
                let (root, start) = suffix(statement)?;
                f.params.contains(&root).then_some((id, i, root, start))
            })
        })
        .collect();
    if candidates.is_empty() || module.has_threads() {
        return;
    }
    let functions = module.functions.iter().chain([&module.entry]);
    let writes = functions.map(written).collect::<Vec<_>>();
    let private = private::analyze(module, &writes);
    let facts = summaries(module, targets, &private, &writes);
    for (id, i, root, start) in candidates {
        if writes[id][root] || !facts[id].storage {
            continue;
        }
        let Statement::Scope { body, .. } = &mut module.functions[id].body[i] else {
            unreachable!()
        };
        let [
            Statement::Assign(_, source),
            Statement::Assign(_, cursor),
            _,
        ] = body.as_mut_slice()
        else {
            unreachable!()
        };
        *source = Expr::local(root, source.ty);
        *cursor = Expr::integer(start);
    }
}

fn suffix(statement: &Statement) -> Option<(usize, i64)> {
    let indexed = indexed(statement)?;
    if indexed.start != 0 {
        return None;
    }
    let slice = indexed.source;
    let ExprKind::Builtin(Builtin::Slice, args) = &slice.kind else {
        return None;
    };
    let (original, start) = match args.as_slice() {
        [original] => (original, 0),
        [original, begin, end, step] if ir::omitted(end) && ir::omitted(step) => {
            let ExprKind::Present(offset) = &begin.kind else {
                return None;
            };
            (
                original,
                offset.tagged_integer_literal().filter(|n| *n >= 0)?,
            )
        }
        _ => return None,
    };
    let ExprKind::Local(root) = original.kind else {
        return None;
    };
    Some((root, start))
}

pub(crate) struct Indexed<'a> {
    pub source: &'a Expr,
    pub start: i64,
    pub item: usize,
    pub body: &'a [Statement],
}

/// Match the canonical indexed traversal of a stable list or suffix.
/// The user body cannot change or inspect the compiler's private cursor.
pub(crate) fn indexed(statement: &Statement) -> Option<Indexed<'_>> {
    let (counter, walk) = traversal(statement)?;
    // An enumerated suffix must keep a separate zero-based counter.
    counter.is_none().then_some(walk)
}

/// The standard enumerate lowering copies the current index before each
/// element read. No offset, user code or callback can intervene.
pub(crate) fn enumerated(statement: &Statement) -> Option<(usize, Indexed<'_>)> {
    let (counter, walk) = traversal(statement)?;
    Some((counter?, walk))
}

fn traversal(statement: &Statement) -> Option<(Option<usize>, Indexed<'_>)> {
    let Statement::Scope { body, clear } = statement else {
        return None;
    };
    let [
        Statement::Assign(list, slice),
        Statement::Assign(index, zero),
        Statement::While(test, steps, otherwise),
    ] = body.as_slice()
    else {
        return None;
    };
    if clear.as_slice() != [*list, *index]
        || !otherwise.is_empty()
        || !matches!(slice.ty, Type::List(_))
    {
        return None;
    }
    let local = |x: &Expr, id: usize| matches!(x.kind, ExprKind::Local(slot) if slot == id);
    let ExprKind::Compare(values, ops) = &test.kind else {
        return None;
    };
    let [cursor, limit] = values.as_slice() else {
        return None;
    };
    let ExprKind::Builtin(Builtin::Len, length) = &limit.kind else {
        return None;
    };
    let (counter, steps) = match steps.as_slice() {
        [Statement::Assign(slot, copy), rest @ ..] if local(copy, *index) && slot != index => {
            (Some(*slot), rest)
        }
        steps => (None, steps),
    };
    let [
        Statement::Assign(element, item),
        Statement::Assign(next, increment),
        rest @ ..,
    ] = steps
    else {
        return None;
    };
    let ExprKind::Builtin(Builtin::SequenceGetInBounds, read) = &item.kind else {
        return None;
    };
    if !matches!(ops.as_slice(), [CmpOp::Lt])
        || !local(cursor, *index)
        || !matches!(length.as_slice(), [source] if local(source, *list))
        || !matches!(read.as_slice(), [source, i] if local(source, *list) && local(i, *index))
        || next != index
        || increment.local_integer_offset() != Some((*index, 1))
    {
        return None;
    }
    // The cursor counts from the start of the original list.
    let hidden = |slot| slot == *index || slot == *list;
    let mut visible = false;
    ir::walk_expressions(rest, &mut |expr| {
        visible |= matches!(expr.kind, ExprKind::Local(slot) if hidden(slot));
    });
    ir::walk_writes(rest, |slot, _| visible |= hidden(slot));
    (!visible).then_some((
        counter,
        Indexed {
            source: slice,
            start: zero.tagged_integer_literal()?,
            item: *element,
            body: rest,
        },
    ))
}

#[cfg(test)]
mod tests {
    use crate::{CompileOptions, compile};

    #[test]
    fn suffix_requires_stable_owners_and_a_private_cursor() {
        let source = include_str!("../../../../tests/fixtures/primitives/stable_suffix.py");
        let calls = |source: &str, plain_native| {
            let options = CompileOptions {
                plain_native,
                ..Default::default()
            };
            compile(source, &options)
                .unwrap()
                .matches("call ptr @imre_seq_slice(")
                .count()
        };
        assert_eq!(calls(source, true), 4);
        assert_eq!(calls(source, false), 2);
        let mutating = source.replace("point.update()", "values.append(point)\n        break");
        // The storage proof covers the entire function, including its second loop.
        assert_eq!(calls(&mutating, false), 4);
    }
}
