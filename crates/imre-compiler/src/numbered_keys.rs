//! Share the lookup, insertion and immediate read of a numbered string key.
use crate::ir::{
    Binary, Builtin, ChildMut, Expr, ExprKind, ItemOrder, Module, Node, Statement, Type, all_nodes,
    statement_children_mut, walk_expressions_mut,
};
use crate::types::Types;
use std::collections::HashMap;

fn local(e: &Expr) -> Option<usize> {
    if let ExprKind::Local(i) = e.kind {
        Some(i)
    } else {
        None
    }
}

/// A split field can bind a private key at its first checked read. Keep that
/// read in place, even when a later field in the same row is missing.
fn key_slot(e: &Expr) -> Option<usize> {
    if let ExprKind::Bind(i, read) = &e.kind
        && let ExprKind::Builtin(Builtin::SplitTextField(..), args) = &read.kind
        && local(&args[0]).is_some()
    {
        Some(*i)
    } else {
        local(e)
    }
}

/// Accept only insertion of a bound integer and its optional increment.
fn capture(
    stmt: &mut Statement,
    types: &Types,
    locals: &mut Vec<Type>,
) -> Option<(usize, usize, Expr)> {
    let Statement::If(test, yes, no) = stmt else {
        return None;
    };
    let ExprKind::Unary(ruff_python_ast::UnaryOp::Not, contains) = &test.kind else {
        return None;
    };
    let ExprKind::Builtin(Builtin::DictContains, args) = &contains.kind else {
        return None;
    };
    let [key, dict] = args.as_slice() else {
        return None;
    };
    let [
        Statement::SetItem(ItemOrder::Assignment, table, index, id),
        rest @ ..,
    ] = yes.as_slice()
    else {
        return None;
    };
    let (k, d, n) = (key_slot(key)?, local(dict)?, local(id)?);
    if !no.is_empty()
        || key.ty != Type::Str
        || id.ty != Type::Int
        || dict.ty != types.dict(Type::Str, Type::Int)
        || (local(table), local(index)) != (Some(d), Some(k))
        || !(rest.is_empty()
            || matches!(rest, [Statement::Assign(i, step)] if *i == n && step.local_integer_offset() == Some((n, 1))))
    {
        return None;
    }
    let ty = types.optional(Type::Int);
    let slot = locals.len();
    locals.push(ty);
    let inserted = Expr {
        ty,
        kind: ExprKind::Present(Box::new(id.clone())),
    };
    let probe = Expr {
        ty,
        kind: ExprKind::Builtin(
            Builtin::DictInsertInt,
            vec![dict.clone(), key.clone(), id.clone()],
        ),
    };
    let bound = Expr {
        ty,
        kind: ExprKind::Bind(slot, Box::new(probe)),
    };
    test.kind = ExprKind::Builtin(Builtin::IsNone, vec![bound]);
    yes[0] = Statement::Assign(slot, inserted);
    Some((d, k, Expr::local(slot, ty)))
}

/// Permit reads in straight-line expressions without user calls, bindings or
/// container mutations. A terminal write happens after all its arguments.
fn reader(stmt: &Statement, types: &Types) -> bool {
    all_nodes(std::slice::from_ref(stmt), &mut |node, parent| match node {
        Node::Statement(s) => matches!(
            s,
            Statement::Assign(..) | Statement::Return(_) | Statement::Expr(_)
        ),
        Node::Expression(e) => match &e.kind {
            ExprKind::Builtin(Builtin::TextWrite, _) => parent.is_none(),
            ExprKind::Builtin(Builtin::Str, args) => args[0].ty == Type::Int,
            ExprKind::Builtin(Builtin::DictGet, args) => {
                args[0].ty == types.dict(Type::Str, Type::Int)
            }
            ExprKind::Builtin(Builtin::FormatJoin | Builtin::SplitTextGap(..), _)
            | ExprKind::Binary(Binary::Add, _, _, ..)
            | ExprKind::Local(_)
            | ExprKind::Str(_)
            | ExprKind::Int(_)
            | ExprKind::Tuple(_) => true,
            _ => false,
        },
    })
}

/// An intervening insertion leaves existing values unchanged, even for
/// equal keys. A new binding of a key slot supersedes its earlier value.
fn rewrite(body: &mut [Statement], types: &Types, locals: &mut Vec<Type>) {
    let mut captured = HashMap::new();
    for stmt in body {
        if let Some((d, k, value)) = capture(stmt, types, locals) {
            captured.insert(k, (d, value));
            continue;
        }
        if matches!(stmt, Statement::Expr(e) if matches!(e.kind,ExprKind::None)) {
            continue;
        }
        if !captured.is_empty() && reader(stmt, types) {
            walk_expressions_mut(std::slice::from_mut(stmt), &mut |e| {
                if let ExprKind::Builtin(Builtin::DictGet, args) = &e.kind
                    && let Some(key) = local(&args[1])
                    && let Some((table, value)) = captured.get(&key)
                    && local(&args[0]) == Some(*table)
                {
                    e.kind = ExprKind::Unwrap(Box::new(value.clone()));
                }
            });
        }
        captured.clear();
        statement_children_mut(stmt, |child| {
            if let ChildMut::Suite(suite) = child {
                rewrite(suite, types, locals)
            }
        });
    }
}

pub(crate) fn specialize(module: &mut Module) {
    for f in module.functions.iter_mut().chain([&mut module.entry]) {
        rewrite(&mut f.body, &module.types, &mut f.locals);
    }
}

#[cfg(test)]
mod tests {
    use crate::{CompileOptions, compile};

    #[test]
    fn only_matching_guarded_keys_share_the_inserted_value() {
        let source = "def lookup(d: dict[str, int], k: str, n: int) -> int:\n    if k not in d:\n        d[k] = n\n        n += 1\n    return d[k]\n";
        let probe = "call i64 @imre_dict_insert_int(";
        let read = "call i64 @imre_dict_get(";
        for (code, plain_native, combined, reread) in [
            (source.to_owned(), false, true, false),
            (source.to_owned(), true, false, true),
            (
                source.replace("d[k] = n", "d[k+'x'] = n"),
                false,
                false,
                true,
            ),
            (source.replace("= n\n", "= int(k)\n"), false, false, true),
            (
                source.replace("return d[k]", "d[k] = 5\n    return d[k]"),
                false,
                true,
                true,
            ),
        ] {
            let ir = compile(
                &code,
                &CompileOptions {
                    plain_native,
                    ..CompileOptions::default()
                },
            )
            .unwrap();
            assert_eq!(ir.contains(probe), combined, "{code}");
            assert_eq!(ir.contains(read), reread, "{code}");
        }
    }
}
