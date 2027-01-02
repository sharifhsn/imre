//! Whole-program upper bounds on visits. The driver and guarded module
//! initializers run at most once. A callee inherits that bound only from
//! a unique, non-repeating call. Count sites rather than distinct callers.

use crate::{Components, Frame};
use imre_ir::{BlockId, Func, Op, Program};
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
        let mut edges = vec![vec![]; body.blocks().len()];
        for b in body.blocks().filter(|&b| frame.live(b)) {
            edges[b.index()].extend(
                body.outgoing(b)
                    .filter(|&e| frame.taken(e))
                    .map(|e| body.target(e)),
            );
        }
        let graph = Components::build(
            body.blocks().filter(|&b| frame.live(b)),
            &edges,
            BlockId::index,
        );
        frame.at_most_once = vec![false; edges.len()];
        for group in graph.order {
            if group.recursive {
                continue;
            }
            let b = group.members[0];
            frame.at_most_once[b.index()] = true;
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
