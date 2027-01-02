//! Bound integer memory through all writes to a fresh list. Start with
//! construction and every independently bounded assignment. Along any
//! chain of element reads, copies and updates, each dynamic write adds its
//! own displacement at most once. Charge the worst case even if indices
//! often differ, a branch skips a store or the value is later overwritten.
use crate::{
    Analysis, Fact, Frame, Interval, Kind, ListOp, Place, Site, frequency, induction, loops,
};
use imre_ir::{Body, Op, Program, Value, verify_body};
use std::collections::{BTreeSet, HashMap};

const ZERO: Interval = Interval {
    min: Some(0),
    max: Some(0),
};

pub(super) fn derive(
    p: &Program,
    a: &Analysis,
    out: &mut HashMap<Site, Interval>,
) -> Result<(), String> {
    let mut counts = HashMap::new();
    for (&root, writers) in &a.element_writers {
        let f = root.function;
        let old = a.slot(Place::Element(root));
        if a.value(root).kind() != Some(Kind::List)
            || old.kind() != Some(Kind::Int)
            || old.interval.word()
        {
            continue;
        }
        let Some(x) = a.exposure.get(&root) else {
            continue;
        };
        let body = &p.function(f).body;
        if x.unknown
            || x.stored
            || x.identity
            || x.resized
            || (x.returned && x.destination.is_none())
            || !body.ops(Body::ENTRY).contains(&root.value)
            || body.edges().any(|e| body.target(e) == Body::ENTRY)
            || a.calls
                .component(f)
                .is_none_or(|g| a.calls.order[g.index()].recursive)
        {
            continue;
        }
        let visits = match counts.entry(f) {
            std::collections::hash_map::Entry::Occupied(e) => e.into_mut(),
            std::collections::hash_map::Entry::Vacant(e) => {
                e.insert(frequency::visits(body, &verify_body(body)?, a, f))
            }
        };
        if let Some(limit) = envelope(p, a, root, writers, visits) {
            out.insert(root, limit);
        }
    }
    Ok(())
}

fn finite(fact: &Fact) -> Option<Interval> {
    (fact.kind() == Some(Kind::Int) && fact.interval.word()).then_some(fact.interval)
}

fn seed(p: &Program, a: &Analysis, root: Site) -> Option<Interval> {
    let body = &p.function(root.function).body;
    let frame = a.frame(root.function);
    let args = body.args(root.value);
    let op = body.op(root.value);
    if op == Op::List {
        let (&first, tail) = args.split_first()?;
        return tail.iter().try_fold(finite(frame.fact(first))?, |acc, &v| {
            Some(acc.union(finite(frame.fact(v))?, false, false))
        });
    }
    let [x, y] = args else { return None };
    let plan = ListOp::resolve(op, frame.fact(*x).kind()?, frame.fact(*y).kind()?)?;
    if plan.in_place() {
        return None;
    }
    let items = |i: usize| finite(&a.elements(&frame.fact(args[i]).sites));
    let initial = items(plan.source())?;
    Some(if plan.both() {
        initial.union(items(1)?, false, false)
    } else {
        initial
    })
}

fn envelope(
    p: &Program,
    a: &Analysis,
    root: Site,
    writers: &BTreeSet<Site>,
    visits: &[Option<i64>],
) -> Option<Interval> {
    let mut start = seed(p, a, root)?;
    let mut growth = ZERO;
    let owner = a.exposure[&root].destination.map(|s| s.function);
    for &writer in writers {
        let body = &p.function(writer.function).body;
        let frame = a.frame(writer.function);
        if body.op(writer.value) != Op::SetIndex || a.sections.contains_key(&writer) {
            return None;
        }
        let args = body.args(writer.value);
        if frame.fact(args[0]).sites.only() != Some(root) {
            return None;
        }
        let v = args[2];
        if let Some(bounds) = finite(frame.fact(v)) {
            start = start.union(bounds, false, false);
            continue;
        }
        if writer.function != root.function && Some(writer.function) != owner {
            return None;
        }
        let delta = offset(body, frame, v, root, 32)?;
        // A permutation in the caller cannot expand the domain. Restrict
        // growing chains to one activation of the fresh allocation.
        if delta == ZERO {
            continue;
        }
        if writer.function != root.function {
            return None;
        }
        growth = induction::project(
            growth,
            ZERO.union(delta, false, false),
            visits[writer.value.index()]?,
            ZERO,
        )?;
    }
    induction::project(start, growth, 1, ZERO)
}

/// Follow direct SSA operands only. A phi or parameter could contain a
/// scalar saved across iterations or from a different allocation.
fn offset(body: &Body, frame: &Frame, v: Value, root: Site, budget: u8) -> Option<Interval> {
    let budget = budget.checked_sub(1)?;
    if frame.fact(v).kind() != Some(Kind::Int) || frame.fact(v).interval.word() {
        return None;
    }
    let base = |x| offset(body, frame, x, root, budget);
    match body.op(v) {
        Op::Index => (frame.fact(body.args(v)[0]).sites.only() == Some(root)).then_some(ZERO),
        Op::Project(i) => {
            let unpack = body.args(v)[0];
            if !matches!(body.op(unpack), Op::Unpack(_)) {
                return None;
            }
            let tuple = body.args(unpack)[0];
            if body.op(tuple) != Op::Tuple {
                return None;
            }
            base(*body.args(tuple).get(i as usize)?)
        }
        _ => loops::translate(body, frame, v, base),
    }
}
