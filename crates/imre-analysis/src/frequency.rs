//! Whole-program upper bounds on visits. The driver and guarded module
//! initializers run at most once. A callee inherits that bound only from
//! a unique, non-repeating call. Count sites rather than distinct callers.

use crate::{Analysis, Components, Frame, loops::CursorGate};
use imre_ir::{BlockId, Body, Func, Graph, Op, Program};
use std::collections::BTreeSet;

pub(super) fn solve(p: &Program, frames: &mut [Frame]) -> BTreeSet<Func> {
    let mut incoming = vec![0usize; frames.len()];
    for frame in frames.iter().filter(|f| f.reachable()) {
        for call in frame.calls.values().flatten() {
            incoming[call.callee.index()] += 1;
        }
    }
    let mut todo = vec![Program::ENTRY];
    todo.extend(p.modules.values().map(|m| m.init));
    while let Some(f) = todo.pop() {
        let frame = &mut frames[f.index()];
        if !frame.reachable() || !frame.at_most_once.is_empty() {
            continue;
        }
        let body = &p.function(f).body;
        frame.at_most_once = once_per_call(body, frame);
        for b in body.blocks().filter(|&b| frame.single_visit(b)) {
            for &v in body.ops(b) {
                if let Some(targets) = frame.calls.get(&v) {
                    for call in targets {
                        if incoming[call.callee.index()] == 1 {
                            todo.push(call.callee);
                        }
                    }
                }
            }
        }
    }

    let mut unique = BTreeSet::new();
    let mut seen = BTreeSet::new();
    for (i, frame) in frames
        .iter()
        .enumerate()
        .filter(|(_, frame)| frame.reachable())
    {
        let body = &p.functions[i].body;
        for b in body.blocks().filter(|&b| frame.live(b)) {
            for &v in body.ops(b) {
                if let Op::Function(f) = body.op(v) {
                    if seen.insert(f) && frame.single_visit(b) {
                        unique.insert(f);
                    } else {
                        unique.remove(&f);
                    }
                }
            }
        }
    }
    unique
}

/// Individual activation bound, independent of its callers' multiplicity.
pub(super) fn once_per_call(body: &Body, frame: &Frame) -> Vec<bool> {
    let edges = live_edges(body, frame);
    let graph = Components::build(
        body.blocks().filter(|&b| frame.live(b)),
        &edges,
        BlockId::index,
    );
    let mut once = vec![false; edges.len()];
    for group in graph.order {
        if !group.recursive {
            once[group.members[0].index()] = true;
        }
    }
    once
}

fn live_edges(body: &Body, frame: &Frame) -> Vec<Vec<BlockId>> {
    let mut edges = vec![vec![]; body.blocks().len()];
    for b in body.blocks().filter(|&b| frame.live(b)) {
        edges[b.index()].extend(
            body.outgoing(b)
                .filter(|&e| frame.taken(e))
                .map(|e| body.target(e)),
        );
    }
    edges
}

/// Bound visits per activation. Peel all single-entry cyclic regions one
/// level at a time. A success enters the remaining graph at most once.
/// Incoming edges for the next level are checked in the *original* CFG
/// (including exceptional edges). An unrecognized region gets no bound.
pub(super) fn visits(body: &Body, graph: &Graph, a: &Analysis, f: Func) -> Vec<Option<i64>> {
    let frame = a.frame(f);
    let mut out = vec![None; body.values().len()];
    let mut assign = |b, count| {
        for &v in body.ops(b) {
            out[v.index()] = count;
        }
    };
    let mut edges = live_edges(body, frame);
    let mut factors = vec![None; edges.len()];
    for b in body.blocks().filter(|&b| frame.live(b)) {
        factors[b.index()] = Some(1i64);
    }
    // Cap depth to keep compilation work linear in CFG size.
    for _ in 0..32 {
        let nodes = body.blocks().filter(|b| factors[b.index()].is_some());
        let regions = Components::build(nodes, &edges, BlockId::index);
        let mut next = vec![None; edges.len()];
        for region in regions.order {
            let first = region.members[0];
            let parent = factors[first.index()].unwrap();
            if !region.recursive {
                assign(first, Some(parent));
                continue;
            }
            let inside = |b| region.members.binary_search(&b).is_ok();
            let mut entries = region.members.iter().copied().filter(|&b| {
                b == Body::ENTRY
                    || graph
                        .incoming(b)
                        .iter()
                        .any(|&e| frame.taken(e) && !inside(graph.source(e)))
            });
            let Some(header) = entries.next() else {
                continue;
            };
            if entries.next().is_some() || header == Body::ENTRY {
                continue;
            }
            let Some(gate) = CursorGate::discover(body, graph, a, f, header) else {
                continue;
            };
            if region
                .members
                .iter()
                .any(|&b| body.ops(b).contains(&gate.cursor))
                || body
                    .outgoing(header)
                    .any(|e| e != gate.yes && frame.taken(e) && inside(body.target(e)))
            {
                continue;
            }
            let Some(count) = gate.steps(a, f).and_then(|n| n.checked_mul(parent)) else {
                continue;
            };
            assign(header, count.checked_add(parent));
            for b in region.members {
                if b != header {
                    next[b.index()] = Some(count);
                }
            }
        }
        if next.iter().all(Option::is_none) {
            break;
        }
        for targets in &mut edges {
            targets.retain(|b| next[b.index()].is_some());
        }
        factors = next;
    }
    out
}

impl Frame {
    /// Direct calls in a live control-flow cycle. This is local to one
    /// dynamic activation, independent of recursion between functions.
    pub fn repeated_calls(&self, body: &Body) -> Vec<imre_ir::Value> {
        let once = once_per_call(body, self);
        body.blocks()
            .filter(|&b| self.live(b) && !once[b.index()])
            .flat_map(|b| body.ops(b))
            .filter(|v| self.calls.contains_key(v))
            .copied()
            .collect()
    }
}
