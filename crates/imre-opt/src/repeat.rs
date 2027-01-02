//! Keep the first successful evaluation of an invariant computation.
//! Repeat only the original ordered scalar update on subsequent turns.
//! No multiplication by a trip count and no floating-point reassociation.
use imre_analysis::{
    Analysis, Kind, Replay,
    loops::{CursorGate, Cycle, Forwarding},
};
use imre_ir::{Binary, BlockId, Body, Builder, EdgeId, Func, Graph, Op, Term, Value};
use std::collections::BTreeSet;

pub(super) fn rewrite(
    body: &Body,
    a: &Analysis,
    replay: &Replay<'_>,
    f: Func,
    graph: &Graph,
    revision: &mut Option<Builder>,
) -> usize {
    if !body.values().any(|v| body.op(v) == Op::Advance) {
        return 0;
    }
    let mut changes = 0;
    for cycle in Cycle::outer(body, graph) {
        if let Some(plan) = plan(body, a, replay, f, graph, cycle) {
            plan.apply(body, revision.get_or_insert_with(|| Builder::edit(body)));
            changes += 1;
        }
    }
    changes
}

struct Plan {
    header: BlockId,
    enter: EdgeId,
    back: EdgeId,
    first: BlockId,
    item: Value,
    update: Value,
    slot: usize,
}

fn plan(
    body: &Body,
    a: &Analysis,
    replay: &Replay<'_>,
    f: Func,
    graph: &Graph,
    mut cycle: Cycle,
) -> Option<Plan> {
    let head = cycle.header;
    let frame = a.frame(f);
    if body.params(head).is_empty() {
        return None;
    }
    let gate = CursorGate::discover(body, graph, a, f, head)?;
    if gate.source != Kind::Range
        || body.ops(head).len() != 2
        || body.term(head).edges().count() != body.outgoing(head).count()
    {
        return None;
    }
    let first = body.target(gate.yes);
    let &item = body.ops(first).first()?;
    if graph.incoming(first) != [gate.yes] || body.op(item) != Op::Item || !graph.unused(item) {
        return None;
    }
    let inside = |b| cycle.members.binary_search(&b).is_ok();
    if !inside(first) || inside(body.target(gate.exit)) {
        return None;
    }
    let &[left, right] = graph.incoming(head) else {
        return None;
    };
    let (back, enter) = if inside(graph.source(left)) {
        (left, right)
    } else {
        (right, left)
    };
    if inside(graph.source(enter))
        || !inside(graph.source(back))
        || !body.term(graph.source(enter)).edges().any(|e| e == enter)
    {
        return None;
    }
    let forwarding = Forwarding::new(body, graph, &cycle);
    let mut changed = None;
    for (i, (&input, &value)) in body.params(head).iter().zip(body.inputs(back)).enumerate() {
        if forwarding.trace(input, value).is_none() && changed.replace((i, input, value)).is_some()
        {
            return None;
        }
    }
    let (slot, acc, update) = changed?;
    if !matches!(
        body.op(update),
        Op::Binary(Binary::Add | Binary::Sub) | Op::Augment(Binary::Add | Binary::Sub)
    ) || !body.ops(graph.source(back)).contains(&update)
    {
        return None;
    }
    let kind = frame.fact(acc).kind()?;
    if !matches!(kind, Kind::Float | Kind::Int)
        || [
            update,
            body.args(update)[0],
            body.args(update)[1],
            body.inputs(enter)[slot],
        ]
        .iter()
        .any(|&v| frame.fact(v).kind() != Some(kind))
    {
        return None;
    }
    // A break, early return or second entry would require a different
    // continuation. Prefer a nested loop or known Python call to avoid
    // paying for a cache on a single inexpensive expression.
    let mut costly = false;
    for &b in &cycle.members {
        if b != head
            && (!matches!(body.term(b), Term::Jump(_) | Term::Branch { .. })
                || body.outgoing(b).any(|e| !inside(body.target(e))))
        {
            return None;
        }
        if b != head
            && body
                .ops(b)
                .iter()
                .any(|&v| body.op(v) == Op::Advance || frame.calls.contains_key(&v))
        {
            costly = true;
        }
    }
    let aliases = forwarding.trace(acc, body.args(update)[0])?;
    if !costly || !isolated(body, &cycle, &aliases, update, back) {
        return None;
    }
    cycle.members.retain(|&b| b != head);
    if !replay.region(f, &cycle.members) {
        return None;
    }
    Some(Plan {
        header: head,
        enter,
        back,
        first,
        item,
        update,
        slot,
    })
}

/// Prove the left input always aliases the accumulator, including
/// through inner phi cycles. No other operation or decision may depend
/// on that state. A mixed input at any join invalidates the proof.
fn isolated(
    body: &Body,
    cycle: &Cycle,
    aliases: &BTreeSet<Value>,
    update: Value,
    back: EdgeId,
) -> bool {
    let depends = |v| v == update || aliases.contains(&v);
    for &b in &cycle.members {
        for &v in body.ops(b) {
            for (i, &x) in body.args(v).iter().enumerate() {
                if depends(x) && (x == update || !(aliases.contains(&v) || (v == update && i == 0)))
                {
                    return false;
                }
            }
        }
        if body.term(b).operand().is_some_and(depends) {
            return false;
        }
        for e in body.outgoing(b) {
            let to = body.target(e);
            if e == back || cycle.members.binary_search(&to).is_err() {
                continue;
            }
            for (&v, &p) in body.inputs(e).iter().zip(body.params(to)) {
                if v == update || aliases.contains(&v) != aliases.contains(&p) {
                    return false;
                }
            }
        }
    }
    true
}

impl Plan {
    fn apply(self, body: &Body, edit: &mut Builder) {
        let loc = body.span(self.update);
        let acc = body.params(self.header)[self.slot];
        let term = body.args(self.update)[1];
        let seed = body.inputs(self.enter)[self.slot];
        let cached = edit.param(self.header, body.span(term));
        let fresh = edit.param(self.header, body.span(self.item));
        // Use the already available seed as an unread placeholder. A
        // zero-turn loop still observes just its initial accumulator.
        for (edge, value, initial) in [(self.enter, seed, true), (self.back, term, false)] {
            let (b, next) = edit.split_edge(edge);
            let flag = edit.emit(b, Op::Bool(initial), &[], loc);
            edit.argument(next, value);
            edit.argument(next, flag);
            edit.end(b, Term::Jump(next), loc);
        }
        let prefix = edit.split_after(self.first, self.item);
        let reuse = edit.block();
        let yes = edit.edge(prefix, &[]);
        let no = edit.edge(reuse, &[]);
        edit.end(
            self.first,
            Term::Branch {
                condition: fresh,
                yes,
                no,
            },
            body.span(self.item),
        );
        let new = edit.emit(reuse, body.op(self.update), &[acc, cached], loc);
        let mut carried = body.params(self.header).to_vec();
        carried[self.slot] = new;
        carried.extend([cached, fresh]);
        let next = edit.edge(self.header, &carried);
        edit.end(reuse, Term::Jump(next), loc);
    }
}
