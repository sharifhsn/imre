//! An exact integer sum of the same read-only query on every iteration.
//!
//! Keep the original range and enter the first iteration normally. The
//! query can raise there, after the visible target has been assigned.
//! A successful query has no further effects and cannot observe the
//! accumulator. In that case exact integer arithmetic permits scaling
//! its result by the trip count. Restore the visible target before exit.
use super::{Binary, Builtin, Expr, ExprKind, Function, Module, Node, Statement, Type, ir};

fn readonly(module: &Module, f: &Function) -> bool {
    // No closures, globals, nested calls, arbitrary truth tests or writes
    // through an argument. A subscript may still fail on first entry.
    let inert = |ty| {
        matches!(ty, Type::Int | Type::Bool | Type::Str | Type::ListInt)
            || (matches!(ty, Type::List(_))
                && matches!(module.types.element(ty), Some(Type::Bool | Type::Int)))
    };
    f.returns == Type::Int
        && f.locals.iter().copied().all(inert)
        && ir::all_nodes(&f.body, &mut |node, _| match node {
            Node::Statement(s) => matches!(
                s,
                Statement::Assign(..)
                    | Statement::If(..)
                    | Statement::Return(_)
                    | Statement::For { .. }
                    | Statement::Scope { .. }
                    | Statement::Clear(_)
                    | Statement::Move(..)
                    | Statement::Break
                    | Statement::Continue
                    | Statement::Exhaust
            ),
            Node::Expression(e) => {
                inert(e.ty)
                    && match &e.kind {
                        ExprKind::Bool(_)
                        | ExprKind::Int(_)
                        | ExprKind::Local(_)
                        | ExprKind::Str(_)
                        | ExprKind::Boolean(..)
                        | ExprKind::Conditional(..) => true,
                        ExprKind::Compare(_, ops) => !ir::Compare::has_identity_or_membership(ops),
                        ExprKind::Binary(
                            Binary::Add | Binary::Subtract | Binary::Multiply,
                            left,
                            right,
                            ..,
                        ) => left.ty == Type::Int && right.ty == Type::Int,
                        ExprKind::Builtin(
                            Builtin::IntExtremum { .. }
                            | Builtin::Len
                            | Builtin::StringGet
                            | Builtin::ListGet(_)
                            | Builtin::SequenceGetInBounds,
                            _,
                        ) => true,
                        _ => false,
                    }
            }
        })
}

fn query(statement: &Statement) -> Option<usize> {
    let Statement::For {
        args,
        body,
        target,
        orelse,
        ..
    } = statement
    else {
        return None;
    };
    let ([count], [Statement::Assign(sum, update)]) = (args.as_slice(), body.as_slice()) else {
        return None;
    };
    let ExprKind::Binary(Binary::Add | Binary::Subtract, left, value, _) = &update.kind else {
        return None;
    };
    let ExprKind::Call(id, arguments) = &value.kind else {
        return None;
    };
    let stable = |e: &Expr| match e.kind {
        ExprKind::Local(slot) => slot != *target && slot != *sum,
        ExprKind::Int(_) | ExprKind::Str(_) | ExprKind::Bool(_) => true,
        _ => false,
    };
    (target != sum
        && orelse.is_empty()
        && count.ty == Type::Int
        && stable(count)
        && update.ty == Type::Int
        && left.ty == Type::Int
        && value.ty == Type::Int
        && matches!(left.kind, ExprKind::Local(i) if i == *sum)
        && arguments.values.iter().all(stable))
    .then_some(*id)
}

fn scale(statement: &mut Statement) {
    let Statement::For {
        body, target, args, ..
    } = statement
    else {
        unreachable!()
    };
    let Statement::Assign(_, update) = &mut body[0] else {
        unreachable!()
    };
    let ExprKind::Binary(_, _, term, _) = &mut update.kind else {
        unreachable!()
    };
    // A literal or untouched local remains the original trip count even
    // if a later range pass changes the hidden control slots.
    let count = args[0].clone();
    let original = std::mem::replace(term.as_mut(), Expr::none());
    **term = Expr {
        ty: Type::Int,
        kind: ExprKind::Binary(
            Binary::Multiply,
            Box::new(original),
            Box::new(count.clone()),
            None,
        ),
    };
    body.push(Statement::Assign(
        *target,
        Expr {
            ty: Type::Int,
            kind: ExprKind::Binary(
                Binary::Subtract,
                Box::new(count),
                Box::new(Expr::integer(1)),
                None,
            ),
        },
    ));
    body.push(Statement::Break);
}

pub(super) fn specialize(module: &mut Module) {
    let mut proofs = vec![None; module.functions.len()];
    let mut functions = Vec::new();
    for (index, f) in module.functions.iter().enumerate() {
        let mut found = false;
        ir::walk_statements(&f.body, &mut |statement| {
            if let Some(id) = query(statement) {
                found |= *proofs[id].get_or_insert_with(|| readonly(module, &module.functions[id]));
            }
        });
        if found {
            functions.push(index);
        }
    }
    if functions.is_empty()
        || module.has_threads()
        || !crate::split_fields::no_identity_observers(module)
    {
        return;
    }
    for index in functions {
        ir::rewrite_statements(&mut module.functions[index].body, &mut |statement| {
            if query(statement).is_some_and(|id| proofs[id] == Some(true)) {
                scale(statement);
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folded(source: &str) -> bool {
        let graph = crate::modules::SourceGraph::single(source).unwrap();
        let mut module = crate::frontend::lower(&graph).unwrap();
        specialize(&mut module);
        crate::verify::module(&module).unwrap();
        let mut found = false;
        ir::walk_statements(&module.functions[1].body, &mut |stmt| {
            found |= matches!(stmt, Statement::Break);
        });
        found
    }

    #[test]
    fn scale_only_stable_read_only_integer_queries() {
        let source = r#"
def lookup(values: list[int], i: int) -> int:
    return values[i]

def many(values: list[int], n: int) -> int:
    total = 0
    for i in range(n):
        total += lookup(values, 0)
    return total

print(many([7], 5))
"#;
        assert!(folded(source));
        for (before, after) in [
            ("values, 0", "values, i"),
            ("values, 0", "values, total"),
            ("return values[i]", "values.append(i)\n    return values[i]"),
            ("return values[i]", "print(i)\n    return values[i]"),
            ("range(n)", "range(1, n)"),
        ] {
            assert!(!folded(&source.replace(before, after)), "{after}");
        }
    }
}
