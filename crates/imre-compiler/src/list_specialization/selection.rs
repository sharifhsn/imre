//! Turn a prefix or suffix copied by a simple enumerate loop into a
//! single list slice. The result still owns its own mutable storage.

use crate::borrows::slices::enumerated;
use crate::ir::{self, Builtin, ChildMut, Expr, ExprKind, Function, Statement, Type};
use crate::types::Types;
use ruff_python_ast::CmpOp;

fn local(expr: &Expr, slot: usize) -> bool {
    matches!(expr.kind, ExprKind::Local(id) if id == slot)
}

/// Convert the relational test on a zero-based ordinal to a half-open
/// bound. Negative constants must be clamped before slice normalization.
fn boundary(test: &Expr, ordinal: usize) -> Option<(bool, i64)> {
    let ExprKind::Compare(values, ops) = &test.kind else {
        return None;
    };
    let ([a, b], [op]) = (values.as_slice(), ops.as_slice()) else {
        return None;
    };
    let (bound, reversed) = if local(a, ordinal) {
        (b, false)
    } else if local(b, ordinal) {
        (a, true)
    } else {
        return None;
    };
    let (suffix, inclusive) = match (op, reversed) {
        (CmpOp::GtE, false) | (CmpOp::LtE, true) => (true, true),
        (CmpOp::Gt, false) | (CmpOp::Lt, true) => (true, false),
        (CmpOp::LtE, false) | (CmpOp::GtE, true) => (false, true),
        (CmpOp::Lt, false) | (CmpOp::Gt, true) => (false, false),
        _ => return None,
    };
    let edge = bound.tagged_integer_literal()? + i64::from(suffix != inclusive);
    (edge < 1 << 62).then_some((suffix, edge.max(0)))
}

fn selection(
    init: &Statement,
    loop_: &Statement,
    private: &[bool],
    types: &Types,
) -> Option<Statement> {
    let Statement::Assign(dst, empty) = init else {
        return None;
    };
    if !matches!(&empty.kind, ExprKind::List(items) if items.is_empty()) {
        return None;
    }
    let (position, walk) = enumerated(loop_)?;
    if walk.start != 0
        || !private[position]
        || !private[walk.item]
        || walk.source.ty != empty.ty
        || !matches!(walk.source.kind, ExprKind::Local(src) if src != *dst)
        || !matches!(
            types.element(empty.ty),
            Some(Type::Str | Type::Bytes | Type::Bool | Type::Float)
        )
    {
        return None;
    }
    let [Statement::If(test, yes, no)] = walk.body else {
        return None;
    };
    let [Statement::Expr(append)] = yes.as_slice() else {
        return None;
    };
    let ExprKind::Builtin(Builtin::Append, args) = &append.kind else {
        return None;
    };
    if !no.is_empty()
        || !matches!(args.as_slice(), [out, value] if local(out, *dst) && local(value, walk.item))
    {
        return None;
    }
    let (suffix, edge) = boundary(test, position)?;
    let ty = types.optional(Type::Int);
    let mut args = vec![
        walk.source.clone(),
        Expr::absent(ty),
        Expr::absent(ty),
        Expr::absent(ty),
    ];
    args[if suffix { 1 } else { 2 }] = Expr {
        ty,
        kind: ExprKind::Present(Box::new(Expr::integer(edge))),
    };
    Some(Statement::Assign(
        *dst,
        Expr {
            ty: empty.ty,
            kind: ExprKind::Builtin(Builtin::Slice, args),
        },
    ))
}

fn rewrite(body: &mut Vec<Statement>, private: &[bool], types: &Types) {
    let mut kept = 0;
    for index in 0..body.len() {
        if kept != 0
            && let Some(copy) = selection(&body[kept - 1], &body[index], private, types)
        {
            body[kept - 1] = copy;
            continue;
        }
        // A handler or finally suite might observe a partially filled list.
        if !matches!(body[index], Statement::Try { .. }) {
            ir::statement_children_mut(&mut body[index], |child| {
                if let ChildMut::Suite(inner) = child {
                    rewrite(inner, private, types);
                }
            });
        }
        body.swap(kept, index);
        kept += 1;
    }
    body.truncate(kept);
}

pub(super) fn specialize(function: &mut Function, types: &Types) {
    if !function.locals.iter().any(|ty| matches!(ty, Type::List(_))) {
        return;
    }
    let private = function.single_use_locals();
    rewrite(&mut function.body, &private, types);
}

#[cfg(test)]
mod tests {
    #[test]
    fn copy_only_an_unobserved_selection_into_a_fresh_list() {
        let source = r#"
def suffix(words: list[str]) -> list[str]:
    result: list[str] = []
    for i, word in enumerate(words):
        if i >= 2:
            result.append(word)
    return result
"#;
        for (program, sliced) in [
            (source.to_owned(), true),
            (source.replace("i >= 2", "3 >= i"), true),
            (source.replace("i >= 2", "i == 2"), false),
            (source.replace("i >= 2", "i >= len(words)"), false),
            (source.replace("= []", "= words"), false),
            (source.replace("append(word)", "append(word + '!')"), false),
            (
                source.replace("append(word)", "append(word)\n        print(i)"),
                false,
            ),
        ] {
            let ir = crate::compile(&program, &crate::CompileOptions::default()).unwrap();
            assert_eq!(
                ir.contains("call ptr @imre_seq_slice("),
                sliced,
                "{program}"
            );
        }
    }
}
