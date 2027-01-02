//! Pay a single test on an already evaluated input to keep a bounded
//! domain precise in a hot continuation. No execution is replayed. A
//! normal edge carries each guarded argument into a distinct SSA value.
use crate::{Budget, Statistics};
use imre_analysis::{Analysis, Frame, Growth, Kind, analyze_verified};
use imre_ir::{Body, Builtin, Func, Op, Value, VerifiedProgram};

fn origin(body: &Body, mut v: Value) -> Value {
    while let Op::ReadLocal(_) = body.op(v) {
        v = body.args(v)[0];
    }
    v
}

fn growth(body: &Body, frame: &Frame, v: Value) -> Option<(Growth, Value)> {
    let args = body.args(v);
    match (body.op(v), args) {
        (Op::Call, [f, x]) if frame.fact(*f).kind() == Some(Kind::Native(Builtin::Factorial)) => {
            Some((Growth::Factorial, *x))
        }
        (Op::Call, [f, x, n]) if frame.fact(*f).kind() == Some(Kind::Native(Builtin::Pow)) => {
            Some((
                Growth::argument(imre_ir::Binary::Pow, frame.fact(*x).exact_int()?)?,
                *n,
            ))
        }
        (Op::Binary(bin), [x, n]) => {
            Some((Growth::argument(bin, frame.fact(*x).exact_int()?)?, *n))
        }
        _ => None,
    }
}

fn candidate(body: &Body, frame: &Frame) -> Option<(Value, u32)> {
    if body
        .values()
        .any(|v| matches!(body.op(v), Op::FitsIndex(_)))
    {
        return None;
    }
    // A dynamic trip count is a demand for a bound with effects through
    // the loop and any callees. Do not double straight-line arithmetic.
    for v in body.values().filter(|&v| body.op(v) == Op::Iter) {
        let source = origin(body, body.args(v)[0]);
        if body.op(source) != Op::Call || frame.fact(source).kind() != Some(Kind::Range) {
            continue;
        }
        for &bound in &body.args(source)[1..] {
            let n = origin(body, bound);
            let Some((d, input)) = growth(body, frame, n) else {
                continue;
            };
            let x = origin(body, input);
            let fact = frame.fact(x);
            let limit = d.max_word_input();
            if fact.kind() != Some(Kind::Int)
                || d.image(fact.interval).is_some()
                || fact.interval.min.is_some_and(|v| v > i64::from(limit))
                || fact.interval.max.is_some_and(|v| v < 0)
            {
                continue;
            }
            if body.params(Body::ENTRY).contains(&x) || body.ops(Body::ENTRY).contains(&x) {
                return Some((x, limit));
            }
        }
    }
    None
}

fn weight(b: &Body) -> usize {
    b.blocks().len() + b.edges().len() + b.values().len()
}

pub(super) fn specialize(
    p: &mut VerifiedProgram,
    a: &mut Analysis,
    budget: &mut Budget,
    stats: &mut Statistics,
) -> Result<(), String> {
    if a.policy.wrap()
        || !a.issues.is_empty()
        || budget.rounds == 0
        || budget.extra_rows == 0
        || budget.versions_per_source < 2
    {
        return Ok(());
    }
    let mut trial = None;
    let mut cost = 0;
    let mut count = 0;
    for (i, frame) in a.frames.iter().enumerate().filter(|(_, fr)| fr.reachable()) {
        let f = Func::at(i);
        let b = &p.function(f).body;
        if weight(b) > 2048
            || a.calls
                .component(f)
                .is_none_or(|g| a.calls.order[g.index()].recursive)
        {
            continue;
        }
        let Some((input, limit)) = candidate(b, frame) else {
            continue;
        };
        let Some(copy) = b.guard_index(input, limit)? else {
            continue;
        };
        let extra = weight(&copy) - weight(b);
        if cost + extra > budget.extra_rows {
            continue;
        }
        trial
            .get_or_insert_with(|| p.clone())
            .replace_body(f, copy)?;
        count += 1;
        cost += extra;
    }
    if let Some(trial) = trial {
        let checked = analyze_verified(&trial, a.policy)?;
        if checked.issues.is_empty() {
            *a = checked;
            *p = trial;
            budget.extra_rows -= cost;
            stats.extra_rows += cost;
            stats.guarded_regions += count;
        }
    }
    Ok(())
}
