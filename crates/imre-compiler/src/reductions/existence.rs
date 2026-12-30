//! Short-circuit terminal zero tests of monotone integer counts.
use super::{Binary, Expr, ExprKind, Module, Statement, Type, literal};
use ruff_python_ast::CmpOp;

/// Only consider a function's final three statements. This excludes handlers,
/// finally suites, live indices and all other observations of the final count.
pub(crate) fn specialize(module: &mut Module) {
    if !module.source_frames.is_empty() {
        return;
    }
    for function in &mut module.functions {
        if let [
            ..,
            Statement::Assign(count, zero),
            Statement::Scope { body, .. },
            Statement::Return(result),
        ] = function.body.as_mut_slice()
            && literal(zero) == Some(0)
            && tests_zero(result, *count)
            && let [
                Statement::For {
                    target,
                    args,
                    body,
                    orelse,
                    ..
                },
            ] = body.as_mut_slice()
            && target != count
            && orelse.is_empty()
            && let [Statement::If(test, yes, no)] = body.as_mut_slice()
            && no.is_empty()
            && let [Statement::Assign(slot, increment)] = yes.as_slice()
            && slot == count
            && let Some((source, delta)) = increment.local_integer_offset()
            && source == *count
            && delta != 0
            && total_predicate(test, *target, args)
        {
            // Arbitrary precision prevents wraparound. After one hit the
            // counter cannot return to zero, even for a negative increment.
            yes.push(Statement::Break);
        }
    }
}

fn tests_zero(result: &Expr, count: usize) -> bool {
    let ExprKind::Compare(values, ops) = &result.kind else {
        return false;
    };
    let [a, b] = values.as_slice() else {
        return false;
    };
    let counter = |x: &Expr| matches!(x.kind, ExprKind::Local(slot) if slot == count);
    matches!(ops.as_slice(), [CmpOp::Eq | CmpOp::NotEq])
        && ((counter(a) && literal(b) == Some(0)) || (counter(b) && literal(a) == Some(0)))
}

/// No skipped evaluation may have side effects or raise. In particular a
/// zero divisor on a later iteration must still raise ZeroDivisionError.
fn total_predicate(test: &Expr, target: usize, args: &[Expr]) -> bool {
    let ExprKind::Compare(values, ops) = &test.kind else {
        return false;
    };
    let leaf = |x: &Expr| {
        x.ty == Type::Int && (matches!(x.kind, ExprKind::Local(_)) || literal(x).is_some())
    };
    let nonzero = |x: &Expr| {
        literal(x).is_some_and(|n| n != 0)
            || matches!(x.kind, ExprKind::Local(id) if id == target)
                && matches!(args, [start, _] if literal(start).is_some_and(|n| n > 0))
    };
    matches!(
        ops.as_slice(),
        [CmpOp::Eq | CmpOp::NotEq | CmpOp::Lt | CmpOp::LtE | CmpOp::Gt | CmpOp::GtE]
    ) && values.iter().all(|x| {
        leaf(x)
            || matches!(&x.kind,
                ExprKind::Binary(Binary::Modulo | Binary::FloorDivide, a, b, ..)
                    if leaf(a) && leaf(b) && nonzero(b))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn skip_only_unobservable_iterations() {
        for (start, predicate, result, expected) in [
            ("2", "n % i == 0", "count == 0", true),
            ("0", "i % 3 == 1", "0 != count", true),
            ("-2", "n % i == 0", "count == 0", false),
            ("1", "n % i == 0", "count == 2", false),
            ("1", "n % i == 0", "count == i", false),
            ("1", "int(str(i)) == n", "count == 0", false),
        ] {
            let source = format!(
                "def test(n: int) -> bool:\n    i = 0\n    count = 0\n    for i in range({start}, n):\n        if {predicate}:\n            count += 1\n    return {result}\n"
            );
            let graph = crate::modules::SourceGraph::single(&source).unwrap();
            let mut module = crate::frontend::lower(&graph).unwrap();
            crate::tuples::scalarize(&mut module);
            specialize(&mut module);
            let mut found = false;
            crate::ir::walk_statements(&module.functions[0].body, &mut |stmt| {
                found |= matches!(stmt, Statement::Break);
            });
            assert_eq!(found, expected, "{source}");
        }
    }
}
