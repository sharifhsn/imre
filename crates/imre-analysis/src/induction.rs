//! Derive non-cyclic bounds after widening has stabilized. A private
//! iterator limits successful entries to the loop body. Combine that
//! limit with a relative transfer for one arbitrary successful step.
//! The proof depends on logical operations, never the chosen integer ABI.

use crate::loops::{CursorLoop, offsets};
use crate::{Analysis, Frame, Interval, Kind, Site};
use imre_ir::{Body, Func, Graph, Op, Program, Value, verify_body};
use std::collections::HashMap;

#[derive(Default)]
pub(super) struct Limits {
    pub values: HashMap<Site, Interval>,
    pub results: HashMap<Func, Interval>,
    pub elements: HashMap<Site, Interval>,
    pub builders: HashMap<Site, Site>,
}
impl Limits {
    pub fn is_empty(&self) -> bool {
        self.values.is_empty()
            && self.results.is_empty()
            && self.elements.is_empty()
            && self.builders.is_empty()
    }
}

/// The feedback delta includes zero, accounting for any iteration
/// count from zero up to the limit. Intermediates need their own
/// displacement; the counter may temporarily exceed its final bound.
pub(super) fn project(
    start: Interval,
    delta: Interval,
    n: i64,
    extra: Interval,
) -> Option<Interval> {
    let endpoint = |seed: i64, d: i64, x: i64| {
        i64::try_from(i128::from(seed) + i128::from(n) * i128::from(d) + i128::from(x)).ok()
    };
    Some(Interval::new(
        endpoint(start.min?, delta.min?, extra.min?)?,
        endpoint(start.max?, delta.max?, extra.max?)?,
    ))
}

fn counter(
    frame: &Frame,
    body: &Body,
    g: &Graph,
    r: &CursorLoop,
    index: usize,
    n: i64,
) -> Option<Vec<(Value, Interval)>> {
    let param = body.params(r.header)[index];
    let start = frame.fact(body.inputs(r.enter)[index]);
    if frame.fact(param).kind() != Some(Kind::Int)
        || frame.fact(param).interval.word()
        || start.kind() != Some(Kind::Int)
        || !start.interval.word()
    {
        return None;
    }
    let relation = offsets(body, g, frame, r, param);
    let mut delta = Interval::point(0);
    for &edge in &r.back {
        delta = delta.union(*relation.get(&body.inputs(edge)[index])?, false, false);
    }
    let mut result = Vec::new();
    for (v, extra) in relation {
        let old = frame.fact(v).interval;
        if old.word() {
            continue;
        }
        // Header expressions can run once more, on exhaustion. Values
        // defined after a successful step have at most n-1 prior updates.
        let at_header = v == param || body.ops(r.header).contains(&v);
        let rounds = if at_header {
            n
        } else {
            n.saturating_sub(1).max(0)
        };
        if let Some(mut limit) = project(start.interval, delta, rounds, extra) {
            if let Some(lo) = old.min {
                limit.min = Some(lo.max(limit.min?));
            }
            if let Some(hi) = old.max {
                limit.max = Some(hi.min(limit.max?));
            }
            if limit.min? <= limit.max? {
                result.push((v, limit));
            }
        }
    }
    Some(result)
}

pub(super) fn derive(p: &Program, a: &Analysis) -> Result<Limits, String> {
    let mut result = Limits::default();
    for (i, frame) in a.frames.iter().enumerate().filter(|(_, fr)| fr.reachable()) {
        let f = Func::at(i);
        let body = &p.function(f).body;
        let interested = if a.policy.wrap() {
            Op::ListBuilder
        } else {
            Op::Advance
        };
        let post = crate::relations::Postconditions::collect(a, body, frame);
        let loops = body.values().any(|v| body.op(v) == interested);
        if post.is_empty() && !loops {
            continue;
        }
        let graph = verify_body(body)?;
        post.apply(f, body, frame, &graph, &mut result);
        if !loops {
            continue;
        }
        for header in body.blocks().filter(|&b| frame.live(b)) {
            let Some(r) = CursorLoop::discover(body, &graph, a, f, header) else {
                continue;
            };
            if let Some((builder, push)) = builder(a, f, body, &graph, &r) {
                result.builders.insert(builder, push);
            }
            if a.policy.wrap() {
                continue;
            }
            let Some(n) = r.steps else {
                continue;
            };
            for index in 0..body.params(header).len() {
                if let Some(proofs) = counter(frame, body, &graph, &r, index, n) {
                    for (value, bounds) in proofs {
                        result.values.insert(Site::new(f, value), bounds);
                    }
                }
            }
        }
    }
    if !a.policy.wrap() {
        crate::updates::derive(p, a, &mut result.elements)?;
    }
    Ok(result)
}

/// Each execution of this fresh builder creates its own cursor in the
/// same preheader. A unique push is on the acyclic success path, so its
/// cardinality is bounded by the traversal even in a filtered expression.
/// Any other resizing operation invalidates the length in the solver.
fn builder(
    a: &Analysis,
    f: Func,
    body: &Body,
    graph: &Graph,
    r: &CursorLoop,
) -> Option<(Site, Site)> {
    let cursor = body.args(r.advance)[0];
    let source = body.args(cursor);
    let preheader = body.ops(graph.source(r.enter));
    if !preheader.contains(&cursor) {
        return None;
    }
    let &value = preheader
        .iter()
        .find(|&&v| body.op(v) == Op::ListBuilder && body.args(v) == source)?;
    let root = Site::new(f, value);
    let writers = a.element_writers.get(&root)?;
    if writers.len() != 1 {
        return None;
    }
    let &push = writers.first()?;
    if push.function != f
        || body.op(push.value) != Op::Call
        || !r.order.iter().any(|&b| body.ops(b).contains(&push.value))
    {
        return None;
    }
    let target = body.args(push.value)[0];
    if !matches!(body.op(target), Op::Get(_))
        || body.args(target) != [value]
        || a.frame(f).fact(target).kind() != Some(Kind::Member(crate::Member::Append))
    {
        return None;
    }
    Some((root, push))
}
