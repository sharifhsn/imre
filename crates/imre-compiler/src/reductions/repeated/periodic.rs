//! Closed sums of a zero-based range index or its positive remainder.
//!
//! Restrict this to a single integer update, either in the loop or in a
//! direct one-argument helper. Keep the original first entry, including
//! its range and initialization checks. No other read, write or callback
//! can observe intermediate values of the accumulator.
use super::{Binary, Builtin, Expr, ExprKind, Function, Module, Statement, Type, ir};

fn binary(op: Binary, left: Expr, right: Expr) -> Expr {
    Expr {
        ty: Type::Int,
        kind: ExprKind::Binary(op, Box::new(left), Box::new(right), None),
    }
}

fn triangle(n: Expr) -> Expr {
    let last = binary(Binary::Subtract, n.clone(), Expr::integer(1));
    binary(
        Binary::FloorDivide,
        binary(Binary::Multiply, n, last),
        Expr::integer(2),
    )
}

fn sum(index: usize, term: &Expr, count: &Expr) -> Option<Expr> {
    let induction =
        |e: &Expr| e.ty == Type::Int && matches!(e.kind, ExprKind::Local(i) if i == index);
    if induction(term) {
        return Some(triangle(count.clone()));
    }
    let ExprKind::Binary(Binary::Modulo, value, period, _) = &term.kind else {
        return None;
    };
    let width = period.tagged_integer_literal()?;
    if !induction(value) || width <= 0 {
        return None;
    }
    // Each full period contributes 0 + 1 + ... + (width - 1).
    // Retain arbitrary precision for both the quotient and the tail.
    let cycle = i128::from(width) * i128::from(width - 1) / 2;
    let full = binary(Binary::FloorDivide, count.clone(), Expr::integer(width));
    let rem = binary(Binary::Modulo, count.clone(), Expr::integer(width));
    Some(binary(
        Binary::Add,
        binary(Binary::Multiply, full, Expr::integer(cycle)),
        triangle(rem),
    ))
}

fn global_term(update: &Expr) -> Option<&Expr> {
    let ExprKind::Builtin(Builtin::MutableGlobalSet(slot), args) = &update.kind else {
        return None;
    };
    let [value] = args.as_slice() else {
        return None;
    };
    let ExprKind::Binary(Binary::Add | Binary::Subtract, old, term, _) = &value.kind else {
        return None;
    };
    (value.ty == Type::Int
        && old.ty == Type::Int
        && term.ty == Type::Int
        && matches!(&old.kind, ExprKind::Builtin(Builtin::MutableGlobalGet(i), reads)
            if i == slot && reads.is_empty()))
    .then_some(term)
}

fn accumulator(f: &Function) -> bool {
    let [param] = f.params.as_slice() else {
        return false;
    };
    if f.returns != Type::None || f.locals[*param] != Type::Int {
        return false;
    }
    let [Statement::Expr(update), rest @ ..] = f.body.as_slice() else {
        return false;
    };
    matches!(
        rest,
        [] | [Statement::Return(Expr {
            kind: ExprKind::None,
            ..
        })]
    ) && global_term(update)
        .is_some_and(|term| matches!(term.kind, ExprKind::Local(i) if i == *param))
}

fn reduce(statement: &mut Statement, helpers: &[bool]) {
    let Statement::For {
        target,
        args,
        body,
        orelse,
        ..
    } = statement
    else {
        return;
    };
    let ([count], [update]) = (args.as_slice(), body.as_mut_slice()) else {
        return;
    };
    if !orelse.is_empty()
        || count.ty != Type::Int
        || !match count.kind {
            ExprKind::Int(_) => true,
            ExprKind::Local(i) => i != *target,
            _ => false,
        }
    {
        return;
    }
    let term = match update {
        Statement::Assign(slot, value)
            if *slot != *target
                && value.ty == Type::Int
                && !matches!(count.kind, ExprKind::Local(i) if i == *slot) =>
        {
            let ExprKind::Binary(Binary::Add | Binary::Subtract, old, term, _) = &mut value.kind
            else {
                return;
            };
            if old.ty != Type::Int || !matches!(old.kind, ExprKind::Local(i) if i == *slot) {
                return;
            }
            term.as_mut()
        }
        Statement::Expr(expr) if global_term(expr).is_some() => {
            let ExprKind::Builtin(_, values) = &mut expr.kind else {
                unreachable!()
            };
            let ExprKind::Binary(_, _, term, _) = &mut values[0].kind else {
                unreachable!()
            };
            term.as_mut()
        }
        Statement::Expr(Expr {
            kind: ExprKind::Call(id, call),
            ..
        }) if helpers[*id] && call.order.as_slice() == [0] && call.values.len() == 1 => {
            &mut call.values[0]
        }
        _ => return,
    };
    let Some(total) = sum(*target, term, count) else {
        return;
    };
    *term = total;
    super::additive::finish(*target, body, count.clone());
}

pub(super) fn specialize(module: &mut Module) {
    let helpers: Vec<_> = module.functions.iter().map(accumulator).collect();
    for f in &mut module.functions {
        ir::rewrite_statements(&mut f.body, &mut |s| reduce(s, &helpers));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_call_must_only_accumulate_its_one_integer_argument() {
        let sample = r#"
counter = 0
def add(x: int) -> None:
    global counter
    counter += x

def run(n: int) -> int:
    global counter
    counter = 0
    for i in range(n):
        add(i % 11)
    return counter

print(run(40))
"#;
        for (before, after, expected) in [
            ("11", "17", true),
            ("i % 11", "i", true),
            ("11", "-4", false),
            ("counter += x", "counter += x\n    print(x)", false),
            ("counter += x", "counter += 2 * x", false),
            ("add(i % 11)", "add(i % 11)\n        print(counter)", false),
            ("i % 11", "i % n", false),
        ] {
            let source = sample.replace(before, after);
            let graph = crate::modules::SourceGraph::single(&source).unwrap();
            let mut module = crate::frontend::lower(&graph).unwrap();
            specialize(&mut module);
            crate::verify::module(&module).unwrap();
            let mut found = false;
            ir::walk_statements(&module.functions[1].body, &mut |s| {
                found |= matches!(s, Statement::Break)
            });
            assert_eq!(found, expected, "{source}");
        }
    }
}
