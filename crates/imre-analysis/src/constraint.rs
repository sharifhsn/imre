use crate::{Fact, Kind};
use imre_ir::{Body, Compare, Op, Unary, Value};

/// Restrict only SSA aliases of the tested subject. Loading the same
/// mutable attribute again would require a separate memory-version proof.
pub(super) fn refine(
    mut operand: impl FnMut(Value) -> Fact,
    body: &Body,
    input: Value,
    fact: &mut Fact,
    mut test: Value,
    mut truth: bool,
) {
    while matches!(body.op(test), Op::Truth | Op::Unary(Unary::Not)) {
        if body.op(test) == Op::Unary(Unary::Not) {
            truth = !truth;
        }
        test = body.args(test)[0];
    }
    let same = |mut v: Value| {
        while let Op::ReadLocal(_) = body.op(v) {
            if v == input {
                return true;
            }
            v = body.args(v)[0];
        }
        v == input
    };
    if let Some(tag) = body.op(test).tested()
        && same(body.args(test)[0])
    {
        fact.kinds = fact.kinds.filtered(|k| (k == Kind::from(tag)) == truth);
        if fact.bottom() {
            *fact = Fact::default();
        }
    } else if truth
        && let Op::FitsIndex(limit) = body.op(test)
        && same(body.args(test)[0])
        && fact.kind() == Some(Kind::Int)
    {
        // This finite domain is valid for every visit to the edge,
        // even when the unguarded fact widens during a later solve.
        // Intersect the input with the guard. A positive constant
        // remains positive when the bound admits zero.
        let upper = i64::from(limit);
        let lo = fact.interval.min.unwrap_or(0).max(0);
        let hi = fact.interval.max.unwrap_or(upper).min(upper);
        if lo <= hi {
            fact.interval = crate::Interval::new(lo, hi);
        }
    } else if same(test) {
        if truth {
            *fact = fact.without(Kind::None).without(Kind::Unbound);
        }
        // Truth is a comparison with zero only for actual integers.
        // The operand, including a short-circuit value, keeps its kind.
        if fact.kind().is_some_and(Kind::integer)
            && let Some(bound) =
                fact.interval
                    .constrained(Compare::Ne, truth, crate::Interval::point(0))
        {
            fact.interval = bound;
        }
    } else if let Op::Compare(op @ (Compare::Is | Compare::IsNot)) = body.op(test) {
        let args = body.args(test);
        if (same(args[0]) && body.op(args[1]) == Op::None)
            || (same(args[1]) && body.op(args[0]) == Op::None)
        {
            if truth == (op == Compare::Is) {
                *fact = Fact::of(Kind::None);
            } else {
                *fact = fact.without(Kind::None);
            }
        }
    } else if fact.kind() == Some(Kind::Int)
        && let Op::Compare(op) = body.op(test)
    {
        let args = body.args(test);
        let (relation, other) = if same(args[0]) {
            (op, args[1])
        } else if same(args[1]) {
            use Compare::*;
            (
                match op {
                    Lt => Gt,
                    Le => Ge,
                    Gt => Lt,
                    Ge => Le,
                    c => c,
                },
                args[0],
            )
        } else {
            return;
        };
        let peer = operand(other);
        if peer.kind().is_some_and(Kind::integer)
            && let Some(interval) = fact.interval.constrained(relation, truth, peer.interval)
        {
            fact.interval = interval;
        }
    }
}

/// Widening can forget a finite bound even when a comparison limits
/// every visit. Re-evaluate the incoming edges using converged peers.
/// A word-sized value can still be too wide to multiply or convert
/// exactly. Retain a strictly tighter enclosure when *every* incoming
/// path justifies it. Never loosen an independent induction proof.
pub(super) fn cuts(
    p: &imre_ir::Program,
    a: &crate::Analysis,
    limits: &mut crate::induction::Limits,
) -> bool {
    use imre_ir::{Func, Term};
    let mut changed = false;
    for (i, frame) in a.frames.iter().enumerate().filter(|(_, f)| f.reachable()) {
        let function = Func::at(i);
        let body = &p.function(function).body;
        let tighter = |next: crate::Interval, old: crate::Interval| {
            next.word() && next != old && next.union(old, false, false) == old
        };
        // Return cells are interprocedural joins, too. A sequence of
        // ever wider exit ranges can exhaust the return budget even
        // after all the operands themselves have become bounded.
        if frame.result.kind() == Some(Kind::Int)
            && frame.result.interval.single().is_none()
            && let std::collections::hash_map::Entry::Vacant(e) = limits.results.entry(function)
        {
            let result = body
                .blocks()
                .filter(|&b| frame.live(b))
                .filter_map(|b| {
                    let Term::Return(v) = body.term(b) else {
                        return None;
                    };
                    let fact = frame.fact(v);
                    Some(if fact.kind() == Some(Kind::Int) {
                        fact.interval
                    } else {
                        crate::Interval::ALL
                    })
                })
                .reduce(|a, b| a.union(b, false, false));
            if let Some(interval) = result.filter(|&i| tighter(i, frame.result.interval)) {
                e.insert(interval);
                changed = true;
            }
        }
        let mut candidates = std::collections::BTreeMap::new();
        for b in body.blocks().filter(|&b| frame.live(b)) {
            for edge in body.outgoing(b).filter(|&e| frame.taken(e)) {
                let target = body.target(edge);
                if target == Body::ENTRY {
                    continue;
                }
                for (&input, &param) in body.inputs(edge).iter().zip(body.params(target)) {
                    let old = frame.fact(param);
                    if old.kind() != Some(Kind::Int) || old.interval.single().is_some() {
                        continue;
                    }
                    let mut fact = frame.fact(input).clone();
                    if let Term::Branch { condition, yes, no } = body.term(b)
                        && (edge == yes || edge == no)
                    {
                        refine(
                            |v| frame.fact(v).clone(),
                            body,
                            input,
                            &mut fact,
                            condition,
                            edge == yes,
                        );
                    }
                    let interval = if fact.kind() == Some(Kind::Int) {
                        fact.interval
                    } else {
                        crate::Interval::ALL
                    };
                    candidates
                        .entry(param)
                        .and_modify(|v: &mut crate::Interval| *v = v.union(interval, false, false))
                        .or_insert(interval);
                }
            }
        }
        for (value, interval) in candidates {
            if tighter(interval, frame.fact(value).interval)
                && let std::collections::hash_map::Entry::Vacant(e) =
                    limits.values.entry(crate::Site::new(function, value))
            {
                e.insert(interval);
                changed = true;
            }
        }
    }
    changed
}
