//! Natural loops driven by a single private cursor. Identify the
//! region once from dominance and edges, independent of source nesting.
use crate::{Analysis, Frame, Interval, Kind, Place, Site};
use imre_ir::{Binary, BlockId, Body, EdgeId, Func, Graph, Op, Term, Unwind, Value};
use std::collections::{BTreeMap, BTreeSet, VecDeque};

pub struct CursorLoop {
    pub steps: Option<i64>,
    pub source: Kind,
    pub header: BlockId,
    pub advance: Value,
    pub enter: EdgeId,
    pub exit: EdgeId,
    pub back: Vec<EdgeId>,
    /// One iteration in forward dataflow order, excluding header and exit.
    pub order: Vec<BlockId>,
}

/// Shared proof that every successful turn consumes one distinct cursor
/// position and that no other operation can consume or reset this cursor.
pub struct CursorGate {
    pub source: Kind,
    pub cursor: Value,
    pub advance: Value,
    pub yes: EdgeId,
    pub exit: EdgeId,
}

impl CursorGate {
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
        let site = Site::new(f, cursor);
        let source = a.slot(Place::IteratorSource(site)).kind()?;
        if body.op(cursor) != Op::Iter
            || !a.exposure.get(&site)?.frame_local()
            || g.sole_user(cursor) != Some(advance)
            || body.ops(header).contains(&cursor)
        {
            return None;
        }
        // The step is only valid on its success edge. A copy of the
        // exhausted cursor or of the step must not be observed elsewhere.
        if !g.available_before(cursor, advance) {
            return None;
        }
        Some(Self {
            source,
            cursor,
            advance,
            yes,
            exit,
        })
    }

    /// Lists and strings have machine-sized lengths even if extended.
    /// A range can be longer but its values never repeat.
    pub fn steps(&self, a: &Analysis, f: Func) -> Option<i64> {
        match self.source {
            Kind::List | Kind::Str | Kind::Bytes | Kind::Argv => Some(i64::MAX),
            Kind::Tuple(n) => Some(i64::from(n)),
            Kind::Range => {
                let elements = a.slot(Place::Element(Site::new(f, self.cursor)));
                if elements.kind() != Some(Kind::Int) {
                    return None;
                }
                let Interval { min, max } = elements.interval;
                (i128::from(max?) - i128::from(min?) + 1).try_into().ok()
            }
            _ => None,
        }
    }
}

/// An outermost cyclic component with one entry. This query includes
/// every structural edge so rewrites can use it before reachability is
/// solved again. Members and entry come from the original CFG.
pub struct Cycle {
    pub header: BlockId,
    pub members: Vec<BlockId>,
}
impl Cycle {
    pub fn outer(body: &Body, g: &Graph) -> impl Iterator<Item = Cycle> {
        let edges: Vec<_> = body
            .blocks()
            .map(|b| body.outgoing(b).map(|e| body.target(e)).collect())
            .collect();
        crate::Components::build(body.blocks(), &edges, BlockId::index)
            .order
            .into_iter()
            .filter_map(move |c| {
                if !c.recursive || c.members.contains(&Body::ENTRY) {
                    return None;
                }
                let mut entries = c.members.iter().copied().filter(|&b| {
                    g.incoming(b)
                        .iter()
                        .any(|&e| c.members.binary_search(&g.source(e)).is_err())
                });
                let header = entries.next()?;
                if entries.next().is_some() {
                    return None;
                }
                Some(Cycle {
                    header,
                    members: c.members,
                })
            })
    }
}

/// Trace unchanged values through block parameters and local reads.
/// Every incoming path, including nested cycles, must come from the same
/// header input. The witness includes the copies visited, so clients can
/// also check competing uses.
pub struct Forwarding<'a> {
    body: &'a Body,
    graph: &'a Graph,
    params: BTreeMap<Value, (BlockId, usize)>,
}
impl<'a> Forwarding<'a> {
    pub fn new(body: &'a Body, graph: &'a Graph, cycle: &Cycle) -> Self {
        let mut params = BTreeMap::new();
        for &b in &cycle.members {
            if b != cycle.header {
                for (i, &p) in body.params(b).iter().enumerate() {
                    params.insert(p, (b, i));
                }
            }
        }
        Self {
            body,
            graph,
            params,
        }
    }
    pub fn trace(&self, source: Value, target: Value) -> Option<BTreeSet<Value>> {
        let mut aliases = BTreeSet::new();
        let mut work = vec![target];
        while let Some(v) = work.pop() {
            if !aliases.insert(v) || v == source {
                continue;
            }
            match self.body.op(v) {
                Op::ReadLocal(_) => work.push(self.body.args(v)[0]),
                Op::Param => {
                    let &(b, i) = self.params.get(&v)?;
                    work.extend(
                        self.graph
                            .incoming(b)
                            .iter()
                            .map(|&e| self.body.inputs(e)[i]),
                    );
                }
                _ => return None,
            }
        }
        aliases.contains(&source).then_some(aliases)
    }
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
        let gate = CursorGate::discover(body, g, a, f, header)?;
        let steps = gate.steps(a, f);
        let CursorGate {
            source,
            advance,
            yes,
            exit,
            ..
        } = gate;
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
            steps,
            header,
            advance,
            enter: enter?,
            exit,
            back,
            order,
        })
    }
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
            let next = translate(body, frame, v, |x| values.get(&x).copied());
            if let Some(delta) = next {
                values.insert(v, delta);
            }
        }
    }
    values
}

/// Transfer an offset relative to an abstract base through a pure expression.
/// The caller supplies the base relation for SSA counters or memory reads.
pub(super) fn translate(
    body: &Body,
    frame: &Frame,
    v: Value,
    base: impl Fn(Value) -> Option<Interval>,
) -> Option<Interval> {
    let args = body.args(v);
    let translated = |x: Value, y: Value, op| {
        let fact = frame.fact(y);
        if !fact.kind()?.integer() || !fact.interval.word() {
            return None;
        }
        let sum = base(x)?.binary(op, fact.interval, Default::default());
        sum.word().then_some(sum)
    };
    match body.op(v) {
        Op::ReadLocal(_) => base(args[0]),
        Op::Augment(Binary::Add) | Op::Binary(Binary::Add) => {
            translated(args[0], args[1], Binary::Add)
                .or_else(|| translated(args[1], args[0], Binary::Add))
        }
        Op::Augment(Binary::Sub) | Op::Binary(Binary::Sub) => {
            translated(args[0], args[1], Binary::Sub)
        }
        _ => None,
    }
}

/// Full-size reservation is safe only if construction cannot filter,
/// stop, call user code, publish the list or raise half way through.
/// Later list updates are immaterial. This uses the cursor proof even
/// when post-construction writes prevent a permanent length invariant.
pub fn dense_builders(body: &Body, a: &Analysis, f: Func) -> Result<BTreeSet<Value>, String> {
    let mut result = BTreeSet::new();
    if !body.values().any(|v| body.op(v) == Op::ListBuilder) {
        return Ok(result);
    }
    let g = imre_ir::verify_body(body)?;
    let frame = a.frame(f);
    for header in body.blocks().filter(|&b| frame.live(b)) {
        let Some(r) = CursorLoop::discover(body, &g, a, f, header) else {
            continue;
        };
        if r.source != Kind::Range || r.steps.is_none() {
            continue;
        }
        let [turn] = r.order.as_slice() else { continue };
        let [.., list, cursor] = body.ops(g.source(r.enter)) else {
            continue;
        };
        if body.op(*list) != Op::ListBuilder
            || body.args(r.advance) != [*cursor]
            || body.args(*cursor) != body.args(*list)
            || !matches!(body.ops(header), [step,ready] if *step==r.advance && body.op(*ready)==Op::Ready)
        {
            continue;
        }
        let [work @ .., lookup, push] = body.ops(*turn) else {
            continue;
        };
        if !matches!(body.op(*lookup), Op::Get(_))
            || frame.fact(*lookup).kind() != Some(Kind::Member(crate::Member::Append))
            || body.args(*lookup) != [*list]
            || body.op(*push) != Op::Call
            || !matches!(body.args(*push),[target,_] if target==lookup)
        {
            continue;
        }
        if work.iter().all(|&v| {
            (body.op(v) == Op::Item && body.args(v) == [r.advance]) || frame.discardable(body, v)
        }) {
            result.insert(*list);
        }
    }
    Ok(result)
}
