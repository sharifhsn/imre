//! Natural loops driven by a single private cursor. Identify the
//! region once from dominance and edges, independent of source nesting.
use crate::{Analysis, Frame, Interval, Kind, Place, Site};
use imre_ir::{Binary, BlockId, Body, EdgeId, Func, Graph, Op, Term, Unwind, Value};
use std::collections::{BTreeMap, VecDeque};

pub struct CursorLoop {
    pub source: Kind,
    pub header: BlockId,
    pub advance: Value,
    pub enter: EdgeId,
    pub exit: EdgeId,
    pub back: Vec<EdgeId>,
    /// One iteration in forward dataflow order, excluding header and exit.
    pub order: Vec<BlockId>,
}

impl CursorLoop {
    pub fn discover(
        body: &Body,
        g: &Graph,
        a: &Analysis,
        f: Func,
        header: BlockId,
    ) -> Option<Self> {
        let frame = a.frame(f);
        let Term::Branch {
            condition,
            yes,
            no: exit,
        } = body.term(header)
        else {
            return None;
        };
        if !frame.taken(yes) || !frame.taken(exit) || body.op(condition) != Op::Ready {
            return None;
        }
        let advance = body.args(condition)[0];
        if body.op(advance) != Op::Advance || !body.ops(header).contains(&advance) {
            return None;
        }
        let cursor = body.args(advance)[0];
        let site = Site {
            function: f,
            value: cursor,
        };
        let source = a.slot(Place::IteratorSource(site)).kind()?;
        if body.op(cursor) != Op::Iter
            || !a.exposure.get(&site)?.frame_local()
            || !unique_use(body, cursor, advance)
            || body.ops(header).contains(&cursor)
        {
            return None;
        }
        // The step is only valid on its success edge. A copy of the
        // exhausted cursor or of the step must not be observed elsewhere.
        if !g.available_before(cursor, advance) {
            return None;
        }
        let mut back = vec![];
        let mut enter = None;
        for &e in g.incoming(header) {
            if !frame.taken(e) {
                continue;
            }
            if g.available_on(advance, e) {
                back.push(e)
            } else if enter.replace(e).is_some() {
                return None;
            }
        }
        if back.is_empty() {
            return None;
        }
        let order = iteration(body, g, frame, header, yes, advance)?;
        // A backedge must be reached through a successful step. A
        // dominance test on Advance alone also includes its false arm.
        if back
            .iter()
            .any(|&e| e != yes && !order.contains(&g.source(e)))
        {
            return None;
        }
        Some(Self {
            source,
            header,
            advance,
            enter: enter?,
            exit,
            back,
            order,
        })
    }
}

fn unique_use(body: &Body, cursor: Value, advance: Value) -> bool {
    !body
        .values()
        .any(|v| v != advance && body.args(v).contains(&cursor))
        && !body.edges().any(|e| body.inputs(e).contains(&cursor))
        && !body
            .blocks()
            .any(|b| body.term(b).operand() == Some(cursor))
}

/// Removing feedback to this header must leave a finite DAG. Reject a
/// nested cycle, break, exception handler or exit by any other path.
fn iteration(
    body: &Body,
    g: &Graph,
    frame: &Frame,
    header: BlockId,
    first: EdgeId,
    advance: Value,
) -> Option<Vec<BlockId>> {
    let mut queue = VecDeque::from([first]);
    let mut remaining = vec![None; body.blocks().len()];
    let mut order = vec![];
    let mut discovered = 0;
    while let Some(e) = queue.pop_front() {
        let b = body.target(e);
        if b == header {
            continue;
        }
        if !g.available_on(advance, e) {
            return None;
        }
        let pending = remaining[b.index()].get_or_insert_with(|| {
            discovered += 1;
            g.incoming(b).iter().filter(|&&e| frame.taken(e)).count()
        });
        *pending = pending.checked_sub(1)?;
        if *pending != 0 {
            continue;
        }
        if body
            .ops(b)
            .iter()
            .any(|&v| matches!(body.inst(v).unwind, Unwind::Handler(_)))
        {
            return None;
        }
        order.push(b);
        match body.term(b) {
            Term::Jump(_) | Term::Branch { .. } => {
                queue.extend(body.term(b).edges().filter(|&e| frame.taken(e)));
            }
            _ => return None,
        }
    }
    (order.len() == discovered).then_some(order)
}

/// Abstractly execute one iteration relative to the candidate parameter.
/// An absent map entry means "no relation known". At a merge, every
/// incoming edge must provide a relation. Operations outside the slice
/// may freely compute other pure predicates or carry other state.
pub fn offsets(
    body: &Body,
    g: &Graph,
    frame: &Frame,
    r: &CursorLoop,
    count: Value,
) -> BTreeMap<Value, Interval> {
    let mut values = BTreeMap::from([(count, Interval::point(0))]);
    for b in std::iter::once(r.header).chain(r.order.iter().copied()) {
        if b != r.header {
            for (i, &param) in body.params(b).iter().enumerate() {
                if frame.fact(param).kind() != Some(Kind::Int) {
                    continue;
                }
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
            if frame.fact(v).kind() != Some(Kind::Int) {
                continue;
            }
            let args = body.args(v);
            let translated = |x: Value, y: Value, op| {
                let offset = values.get(&x)?;
                if !frame.fact(y).kind()?.integer() {
                    return None;
                }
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
