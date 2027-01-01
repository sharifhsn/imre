//! Reduce work when the only observation of a monotone sum is whether
//! it reached a nonzero value. This runs before choosing a machine layout.
//! It neither assumes a particular source-level control pattern nor
//! treats a signed overflow flag as a proof of monotonicity.
use crate::loops::RangeLoop;
use imre_analysis::{Analysis, Frame, Interval, Kind};
use imre_ir::{
    Binary, BlockId, Body, Builder, Compare, EdgeId, Func, Graph, Op, Program, Term, Unary, Value,
    verify_body,
};
use std::collections::BTreeMap;

#[derive(Debug)]
struct Stop {
    edge: EdgeId,
    count: Value,
    result: bool,
}

pub(super) fn rewrite(p: &Program, a: &Analysis, f: Func) -> Result<Option<(Body, usize)>, String> {
    let body = &p.function(f).body;
    if !body.values().any(|v| body.op(v) == Op::Advance) {
        return Ok(None);
    }
    let graph = verify_body(body)?;
    let frame = a.frame(f);
    let mut stops = vec![];
    let mut changes = 0;
    for b in body.blocks().filter(|&b| frame.live(b)) {
        let Some(region) = RangeLoop::discover(body, &graph, a, f, b) else {
            continue;
        };
        if let Some(edges) = short_circuit(body, &graph, frame, &region, a.policy.wrap()) {
            stops.extend(edges);
            changes += 1;
        }
    }
    if stops.is_empty() {
        return Ok(None);
    }
    let mut edit = Builder::edit(body);
    for Stop {
        edge,
        count,
        result,
    } in stops
    {
        let loc = body.end_span(graph.source(edge));
        let (check, otherwise) = edit.split_edge(edge);
        let terminal = edit.block();
        let yes = edit.edge(terminal, &[]);
        let cond = edit.emit(check, Op::Truth, &[count], loc);
        edit.end(
            check,
            Term::Branch {
                condition: cond,
                yes,
                no: otherwise,
            },
            loc,
        );
        let value = edit.emit(terminal, Op::Bool(result), &[], loc);
        edit.end(terminal, Term::Return(value), loc);
    }
    Ok(Some((edit.finish()?, changes)))
}

fn short_circuit(
    body: &Body,
    g: &Graph,
    frame: &Frame,
    r: &RangeLoop,
    wrap: bool,
) -> Option<Vec<Stop>> {
    let exit = body.target(r.exit);
    // All evaluation skipped by the shortcut must be unobservable. The
    // only state machine allowed here is the private finite range.
    for b in std::iter::once(r.header)
        .chain(r.order.iter().copied())
        .chain([exit])
    {
        for &v in body.ops(b) {
            let direct_step =
                matches!(body.op(v), Op::Ready | Op::Item) && body.args(v) == [r.advance];
            if v != r.advance && !direct_step && !frame.discardable(body, v) {
                return None;
            }
        }
    }
    let (count, result) = observed(body, frame, exit, r.exit)?;
    let index = body.params(r.header).iter().position(|&v| v == count)?;
    let seed = body.inputs(r.enter)[index];
    if frame.fact(seed).exact_int() != Some(0) || frame.fact(count).kind() != Some(Kind::Int) {
        return None;
    }

    let offsets = offsets(body, g, frame, r, count);
    let mut delta = Interval::point(0);
    let mut stops = vec![];
    for &edge in &r.back {
        let next = body.inputs(edge)[index];
        let d = *offsets.get(&next)?;
        if d.single() != Some(0) {
            stops.push(Stop {
                edge,
                count: next,
                result,
            });
        }
        delta = delta.union(d, false, false);
    }
    if stops.is_empty() || !(delta.min? >= 0 || delta.max? <= 0) {
        return None;
    }
    // A signed-word range contains at most 2^64 - 1 terms. A unit
    // increment or decrement can cross the sign boundary, but cannot
    // complete a full turn and make this particular test true again.
    if wrap && (delta.min? < -1 || delta.max? > 1) {
        return None;
    }
    Some(stops)
}

/// Find the zero/nonzero demand on an exit, following SSA copies.
fn observed(body: &Body, frame: &Frame, exit: BlockId, edge: EdgeId) -> Option<(Value, bool)> {
    let Term::Return(mut v) = body.term(exit) else {
        return None;
    };
    if frame.fact(v).kind() != Some(Kind::Bool) {
        return None;
    }
    let mut result = true;
    loop {
        let args = body.args(v);
        match body.op(v) {
            Op::ReadLocal(_) | Op::Truth => v = args[0],
            Op::Unary(Unary::Not) => {
                result = !result;
                v = args[0];
            }
            Op::Compare(op @ (Compare::Eq | Compare::Ne)) => {
                if op == Compare::Eq {
                    result = !result;
                }
                if frame.fact(args[0]).exact_int() == Some(0) {
                    v = args[1];
                } else if frame.fact(args[1]).exact_int() == Some(0) {
                    v = args[0];
                } else {
                    return None;
                }
            }
            Op::Param => {
                if let Some(i) = body.params(exit).iter().position(|&p| p == v) {
                    v = body.inputs(edge)[i];
                }
                return Some((v, result));
            }
            _ => return None,
        }
    }
}

/// Abstractly execute one iteration relative to the candidate parameter.
/// An absent map entry means "no relation known". At a merge, every
/// incoming edge must provide a relation. Operations outside the slice
/// may freely compute other pure predicates or carry other state.
fn offsets(
    body: &Body,
    g: &Graph,
    frame: &Frame,
    r: &RangeLoop,
    count: Value,
) -> BTreeMap<Value, Interval> {
    let mut values = BTreeMap::from([(count, Interval::point(0))]);
    for b in std::iter::once(r.header).chain(r.order.iter().copied()) {
        if b != r.header {
            for (i, &param) in body.params(b).iter().enumerate() {
                let mut inputs = g
                    .incoming(b)
                    .iter()
                    .filter(|&&e| frame.taken(e))
                    .map(|&e| values.get(&body.inputs(e)[i]).copied());
                if let Some(Some(first)) = inputs.next()
                    && let Some(merged) =
                        inputs.try_fold(first, |d, e| Some(d.union(e?, false, false)))
                {
                    values.insert(param, merged);
                }
            }
        }
        for &v in body.ops(b) {
            let args = body.args(v);
            let translated = |x: Value, y: Value, op| {
                let offset = values.get(&x)?;
                let d = frame.fact(y).interval;
                let sum = offset.binary(op, d, Default::default());
                sum.word().then_some(sum)
            };
            let next = match body.op(v) {
                Op::ReadLocal(_) => values.get(&args[0]).copied(),
                Op::Augment(Binary::Add) | Op::Binary(Binary::Add) => {
                    translated(args[0], args[1], Binary::Add)
                        .or_else(|| translated(args[1], args[0], Binary::Add))
                }
                Op::Augment(Binary::Sub) | Op::Binary(Binary::Sub) => {
                    translated(args[0], args[1], Binary::Sub)
                }
                _ => None,
            };
            if let Some(delta) = next {
                values.insert(v, delta);
            }
        }
    }
    values
}
