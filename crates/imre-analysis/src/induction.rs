//! Derive non-cyclic bounds after widening has stabilized. A private
//! iterator limits successful entries to the loop body. Combine that
//! limit with a relative transfer for one arbitrary successful step.
//! The proof depends on logical operations, never the chosen integer ABI.

use crate::loops::{CursorLoop, offsets};
use crate::{Analysis, Frame, Interval, Kind, Place, Site};
use imre_ir::{Body, Func, Graph, Op, Program, Value, verify_body};
use std::collections::HashMap;

pub(super) type Limits = HashMap<Site, Interval>;

/// A native sequence index cannot advance more than Py_ssize_t::MAX
/// times, even if a callback extends the sequence. No length hint, exact
/// initial list length, or absence of mutation is assumed. Ranges are
/// different: their length can exceed Py_ssize_t::MAX, but their
/// yielded integers never repeat. Use the span of the values instead.
fn steps(a: &Analysis, body: &Body, f: Func, r: &CursorLoop) -> Option<i64> {
    match r.source {
        Kind::List | Kind::Str | Kind::Argv => Some(i64::MAX),
        Kind::Tuple(n) => Some(i64::from(n)),
        Kind::Range => {
            let cursor = body.args(r.advance)[0];
            let elements = a.slot(Place::Element(Site {
                function: f,
                value: cursor,
            }));
            if elements.kind() != Some(Kind::Int) {
                return None;
            }
            let Interval { min, max } = elements.interval;
            (i128::from(max?) - i128::from(min?) + 1).try_into().ok()
        }
        _ => None,
    }
}

/// The feedback delta includes zero, accounting for any iteration
/// count from zero up to the limit. Intermediates need their own
/// displacement; the counter may temporarily exceed its final bound.
fn project(start: Interval, delta: Interval, n: i64, extra: Interval) -> Option<Interval> {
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
        if !body.values().any(|v| body.op(v) == Op::Advance) {
            continue;
        }
        let graph = verify_body(body)?;
        for header in body.blocks().filter(|&b| frame.live(b)) {
            let Some(r) = CursorLoop::discover(body, &graph, a, f, header) else {
                continue;
            };
            let Some(n) = steps(a, body, f, &r) else {
                continue;
            };
            for index in 0..body.params(header).len() {
                if let Some(proofs) = counter(frame, body, &graph, &r, index, n) {
                    for (value, bounds) in proofs {
                        result.insert(Site { function: f, value }, bounds);
                    }
                }
            }
        }
    }
    Ok(result)
}
