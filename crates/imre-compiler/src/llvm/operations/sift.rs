//! Guarded downward sifts for a binary heap with an optional parallel
//! payload array. Reuse the stable views already selected for this region.
use super::{Binary, Builtin, Emitter, Expr, ExprKind, Statement, Type, Value};
use ruff_python_ast::CmpOp;

fn local(expr: &Expr, ty: Type) -> Option<usize> {
    match expr.kind {
        ExprKind::Local(i) if expr.ty == ty => Some(i),
        _ => None,
    }
}

fn comparison(expr: &Expr) -> Option<(&Expr, CmpOp, &Expr)> {
    let ExprKind::Compare(args, ops) = &expr.kind else {
        return None;
    };
    let ([a, b], [op]) = (args.as_slice(), ops.as_slice()) else {
        return None;
    };
    Some((a, *op, b))
}

/// Match 2*i+1 or i+i+1, keeping both multipliers and addends pure.
fn parent(expr: &Expr) -> Option<usize> {
    let ExprKind::Binary(Binary::Add, a, b, _) = &expr.kind else {
        return None;
    };
    let twice = if b.tagged_integer_literal() == Some(1) {
        a
    } else if a.tagged_integer_literal() == Some(1) {
        b
    } else {
        return None;
    };
    match &twice.kind {
        ExprKind::Binary(Binary::Multiply, i, n, _) if n.tagged_integer_literal() == Some(2) => {
            local(i, Type::Int)
        }
        ExprKind::Binary(Binary::Multiply, n, i, _) if n.tagged_integer_literal() == Some(2) => {
            local(i, Type::Int)
        }
        ExprKind::Binary(Binary::Add, a, b, _) if local(a, Type::Int)? == local(b, Type::Int)? => {
            local(a, Type::Int)
        }
        _ => None,
    }
}

/// Only plain reads at the expected index can be elided. In particular a
/// second evaluation cannot run user code or update a loop variable.
fn read(expr: &Expr, index: usize, offset: i64) -> Option<usize> {
    let ExprKind::Builtin(Builtin::ListGet(_), args) = &expr.kind else {
        return None;
    };
    let [array, at] = args.as_slice() else {
        return None;
    };
    if expr.ty != Type::Int || at.local_integer_offset()? != (index, offset) {
        return None;
    }
    local(array, Type::ListInt)
}

struct Sift {
    position: usize,
    child: usize,
    limit: usize,
    threshold: usize,
    keys: usize,
    payload: Option<usize>,
    maximum: bool,
}

impl Sift {
    fn recognize(test: &Expr, body: &[Statement]) -> Option<Self> {
        let [
            Statement::Assign(child, first),
            Statement::If(prefer, yes, no),
            Statement::If(stop, terminate, other),
            moves @ ..,
            Statement::Assign(position, next),
        ] = body
        else {
            return None;
        };
        let (position, child) = (*position, *child);
        let (left, CmpOp::Lt, end) = comparison(test)? else {
            return None;
        };
        let limit = local(end, Type::Int)?;
        if position == child
            || parent(left)? != position
            || parent(first)? != position
            || local(next, Type::Int)? != child
            || !no.is_empty()
            || !other.is_empty()
            || !matches!(terminate.as_slice(), [Statement::Break])
        {
            return None;
        }
        let ExprKind::Boolean(true, parts) = &prefer.kind else {
            return None;
        };
        let ([valid, choose], [Statement::Assign(target, step)]) =
            (parts.as_slice(), yes.as_slice())
        else {
            return None;
        };
        let (right, CmpOp::Lt, bound) = comparison(valid)? else {
            return None;
        };
        if right.local_integer_offset()? != (child, 1)
            || local(bound, Type::Int)? != limit
            || *target != child
            || step.local_integer_offset()? != (child, 1)
        {
            return None;
        }
        let (a, order, b) = comparison(choose)?;
        let (key, exit, value) = comparison(stop)?;
        let maximum = match (order, exit) {
            (CmpOp::Lt, CmpOp::GtE) => false,
            (CmpOp::Gt, CmpOp::LtE) => true,
            _ => return None,
        };
        let threshold = local(value, Type::Int)?;
        let keys = read(a, child, 1)?;
        if [limit, threshold]
            .iter()
            .any(|i| *i == position || *i == child)
            || read(b, child, 0)? != keys
            || read(key, child, 0)? != keys
        {
            return None;
        }
        let copied = |s: &Statement| {
            let Statement::SetItem(_, array, at, rhs) = s else {
                return None;
            };
            let list = local(array, Type::ListInt)?;
            (local(at, Type::Int)? == position && read(rhs, child, 0)? == list).then_some(list)
        };
        let payload = match moves {
            [one] if copied(one)? == keys => None,
            [one, two] => match (copied(one)?, copied(two)?) {
                (a, b) if a == keys && b != keys => Some(b),
                (a, b) if b == keys && a != keys => Some(a),
                _ => return None,
            },
            _ => return None,
        };
        Some(Self {
            position,
            child,
            limit,
            threshold,
            keys,
            payload,
            maximum,
        })
    }
}

impl Emitter<'_, '_> {
    pub(super) fn sift_prefix(&mut self, test: &Expr, body: &[Statement]) {
        if self.uses_threads || self.has_extensions || self.int_buffers.is_empty() {
            return;
        }
        let Some(plan) = Sift::recognize(test, body) else {
            return;
        };
        if [plan.position, plan.child, plan.limit, plan.threshold]
            .into_iter()
            .any(|i| self.locals[i] != Type::Int || self.expression_rebound[i])
            || !self.owns_slot(plan.position)
            || !self.owns_slot(plan.child)
        {
            return;
        }
        let Some((keys, n)) = self.int_buffers.get(&plan.keys).cloned() else {
            return;
        };
        let (values, m) = if let Some(i) = plan.payload {
            let Some(view) = self.int_buffers.get(&i).cloned() else {
                return;
            };
            view
        } else {
            ("null".into(), "0".into())
        };
        self.output
            .local_helper("int_sift_prefix", include_str!("int_sift_prefix.ll"));
        let position = self.borrow_slot(plan.position).operand;
        let limit = self.borrow_slot(plan.limit).operand;
        let threshold = self.borrow_slot(plan.threshold).operand;
        let result = self.instruction(format!(
            "call i64 @int_sift_prefix(ptr {keys}, i64 {n}, ptr {values}, i64 {m}, i64 {position}, i64 {limit}, i64 {threshold}, i1 {}, i1 {})",
            plan.maximum, plan.payload.is_some()
        ));
        // A committed iteration strictly increases position and assigns
        // child to that same immediate. Only child's previous word could
        // own a heap integer. An empty prefix must leave child untouched.
        let changed = self.instruction(format!("icmp ne i64 {result}, {position}"));
        self.when(&changed, |code| {
            code.line(format!("store i64 {result}, ptr %local{}", plan.position));
            code.store(
                plan.child,
                &Value {
                    ty: Type::Int,
                    operand: result,
                    small_integer: true,
                },
            );
        });
    }
}

#[cfg(test)]
mod tests {
    use crate::{CompileOptions, compile};

    const CALL: &str = "call i64 @int_sift_prefix(";

    #[test]
    fn sift_requires_an_exact_order_and_stable_views() {
        let cases = include_str!("../../../../../tests/fixtures/primitives/heap_moves.py");
        let route = include_str!("../../../../../examples/route_planner.py");
        for (source, calls) in [(cases, 3), (route, 1)] {
            for plain_native in [false, true] {
                let options = CompileOptions {
                    plain_native,
                    ..Default::default()
                };
                let llvm = compile(source, &options).unwrap();
                assert_eq!(
                    llvm.matches(CALL).count(),
                    if plain_native { 0 } else { calls }
                );
            }
        }
        for (from, to) in [
            (
                "if costs[child] >= last_cost",
                "if costs[child] > last_cost",
            ),
            (
                "costs[child + 1] < costs[child]",
                "costs[child + 1] <= costs[child]",
            ),
            ("child + 1 < length", "child + 1 <= length"),
            ("costs[child] >= last_cost", "costs[child] >= position"),
            ("child += 1", "child += 2"),
            (
                "nodes[position] = nodes[child]",
                "nodes[position] = costs[child]",
            ),
            (
                "nodes[position] = nodes[child]",
                "nodes[position] = nodes[child + 1]",
            ),
            ("position = child", "position = child + 1"),
            (
                "position = child",
                "print(child)\n            position = child",
            ),
        ] {
            assert!(route.contains(from));
            let llvm = compile(&route.replace(from, to), &CompileOptions::default()).unwrap();
            assert!(!llvm.contains(CALL), "{to}");
        }
    }
}
