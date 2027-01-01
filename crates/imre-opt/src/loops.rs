//! Natural loops driven by a single private range cursor. Identify the
//! region once from dominance and edges, independent of source nesting.
use imre_analysis::{Analysis, Frame, Kind, Place, Site};
use imre_ir::{BlockId, Body, EdgeId, Func, Graph, Op, Term, Unwind, Value};
use std::collections::VecDeque;

pub(super) struct RangeLoop {
    pub header: BlockId,
    pub advance: Value,
    pub enter: EdgeId,
    pub exit: EdgeId,
    pub back: Vec<EdgeId>,
    /// One iteration in forward dataflow order, excluding header and exit.
    pub order: Vec<BlockId>,
}

impl RangeLoop {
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
        if body.op(cursor) != Op::Iter
            || !a.exposure.get(&site)?.frame_local()
            || a.slot(Place::IteratorSource(site)).kind() != Some(Kind::Range)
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
        Some(Self {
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
