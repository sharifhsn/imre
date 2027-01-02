use crate::{BlockId, EdgeId, Op, Span, Value};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unwind {
    Infallible,
    Propagate,
    Handler(EdgeId),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Term {
    Jump(EdgeId),
    Branch {
        condition: Value,
        yes: EdgeId,
        no: EdgeId,
    },
    Return(Value),
    Raise(Value),
    Yield {
        value: Value,
        resume: EdgeId,
        throw: EdgeId,
        close: EdgeId,
    },
}

impl Term {
    pub fn operand(self) -> Option<Value> {
        match self {
            Self::Jump(_) => None,
            Self::Branch { condition, .. } => Some(condition),
            Self::Return(v) | Self::Raise(v) | Self::Yield { value: v, .. } => Some(v),
        }
    }

    pub fn edges(self) -> impl Iterator<Item = EdgeId> {
        match self {
            Self::Jump(e) => [Some(e), None, None],
            Self::Branch { yes, no, .. } => [Some(yes), Some(no), None],
            Self::Yield {
                resume,
                throw,
                close,
                ..
            } => [Some(resume), Some(throw), Some(close)],
            Self::Return(_) | Self::Raise(_) => [None; 3],
        }
        .into_iter()
        .flatten()
    }
}

#[derive(Debug, Clone, Copy)]
struct Slice {
    start: u32,
    end: u32,
}

impl Slice {
    fn store(pool: &mut Vec<Value>, values: &[Value]) -> Self {
        let start = u32::try_from(pool.len()).expect("operand table overflow");
        let end = start
            .checked_add(values.len().try_into().expect("too many operands"))
            .expect("operand table overflow");
        pool.extend_from_slice(values);
        Self { start, end }
    }
    fn get(self, pool: &[Value]) -> &[Value] {
        &pool[self.start as usize..self.end as usize]
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Instruction {
    pub op: Op,
    pub unwind: Unwind,
    args: Slice,
}

#[derive(Debug, Clone, Copy)]
struct Block {
    params: Slice,
    ops: Slice,
    term: Term,
}

#[derive(Debug, Clone, Copy)]
struct Edge {
    to: BlockId,
    args: Slice,
}

/// Dense rows. Source ranges and the shared operand pool stay off the
/// instruction scan path. A Value names exactly one instruction, including
/// block parameters and effect-only instructions returning None.
#[derive(Debug, Clone)]
pub struct Body {
    insts: Vec<Instruction>,
    locations: Vec<Span>,
    blocks: Vec<Block>,
    ends: Vec<Span>,
    edges: Vec<Edge>,
    pool: Vec<Value>,
}

impl Body {
    pub const ENTRY: BlockId = BlockId::new(0);
    /// Test uses in all three operand spaces. Dead rows can only prevent
    /// elimination. The caller still evaluates every argument.
    pub fn reads(&self, v: Value) -> bool {
        self.values().any(|i| self.args(i).contains(&v))
            || self.edges().any(|e| self.inputs(e).contains(&v))
            || self.blocks().any(|b| self.term(b).operand() == Some(v))
    }
    pub fn values(&self) -> impl ExactSizeIterator<Item = Value> {
        (0..self.insts.len()).map(Value::at)
    }
    pub fn blocks(&self) -> impl ExactSizeIterator<Item = BlockId> {
        (0..self.blocks.len()).map(BlockId::at)
    }
    pub fn edges(&self) -> impl ExactSizeIterator<Item = EdgeId> {
        (0..self.edges.len()).map(EdgeId::at)
    }
    pub fn inst(&self, v: Value) -> Instruction {
        self.insts[v.index()]
    }
    pub fn op(&self, v: Value) -> Op {
        self.inst(v).op
    }
    pub fn span(&self, v: Value) -> Span {
        self.locations[v.index()]
    }
    pub fn args(&self, v: Value) -> &[Value] {
        self.inst(v).args.get(&self.pool)
    }
    pub fn term(&self, b: BlockId) -> Term {
        self.blocks[b.index()].term
    }
    pub fn end_span(&self, b: BlockId) -> Span {
        self.ends[b.index()]
    }
    pub fn params(&self, b: BlockId) -> &[Value] {
        self.blocks[b.index()].params.get(&self.pool)
    }
    pub fn ops(&self, b: BlockId) -> &[Value] {
        self.blocks[b.index()].ops.get(&self.pool)
    }
    pub fn target(&self, e: EdgeId) -> BlockId {
        self.edges[e.index()].to
    }
    pub fn inputs(&self, e: EdgeId) -> &[Value] {
        self.edges[e.index()].args.get(&self.pool)
    }
    pub fn outgoing(&self, b: BlockId) -> impl Iterator<Item = EdgeId> + '_ {
        self.ops(b)
            .iter()
            .filter_map(|&v| match self.inst(v).unwind {
                Unwind::Handler(e) => Some(e),
                _ => None,
            })
            .chain(self.term(b).edges())
    }
}

#[derive(Default)]
struct Draft {
    params: Vec<Value>,
    ops: Vec<Value>,
    end: Option<(Term, Span)>,
}

/// Staging representation for SSA construction. A loop header can grow
/// parameters before or after either input edge has been discovered.
pub struct Builder {
    body: Body,
    blocks: Vec<Draft>,
    edges: Vec<(BlockId, Vec<Value>)>,
}

impl Default for Builder {
    fn default() -> Self {
        Self::new()
    }
}

impl Builder {
    /// Open a verified revision for rewriting. Preserve every existing
    /// instruction and edge ID, rebuilding the packed slices only once.
    /// Callers publish the new revision only after verification succeeds.
    pub fn edit(body: &Body) -> Self {
        let mut builder = Self::new();
        for v in body.values() {
            let inst = body.inst(v);
            let new = builder.alloc(inst.op, body.args(v), body.span(v), inst.unwind);
            debug_assert_eq!(v, new);
        }
        builder.blocks = body
            .blocks()
            .map(|b| Draft {
                params: body.params(b).to_vec(),
                ops: body.ops(b).to_vec(),
                end: Some((body.term(b), body.end_span(b))),
            })
            .collect();
        builder.edges = body
            .edges()
            .map(|e| (body.target(e), body.inputs(e).to_vec()))
            .collect();
        builder
    }

    /// Interpose a fresh, unterminated block. The returned continuation
    /// carries the original argument tuple to the original destination.
    /// This is only for ordinary edges, never handler or resume entries.
    pub fn split_edge(&mut self, edge: EdgeId) -> (BlockId, EdgeId) {
        let block = self.block();
        let old = std::mem::replace(&mut self.edges[edge.index()], (block, vec![]));
        let next = EdgeId::at(self.edges.len());
        self.edges.push(old);
        (block, next)
    }

    pub fn new() -> Self {
        Self {
            body: Body {
                insts: vec![],
                locations: vec![],
                blocks: vec![],
                ends: vec![],
                edges: vec![],
                pool: vec![],
            },
            blocks: vec![Draft::default()],
            edges: vec![],
        }
    }

    pub fn block(&mut self) -> BlockId {
        let b = BlockId::at(self.blocks.len());
        self.blocks.push(Draft::default());
        b
    }

    pub fn edge(&mut self, to: BlockId, args: &[Value]) -> EdgeId {
        let e = EdgeId::at(self.edges.len());
        self.edges.push((to, args.to_vec()));
        e
    }

    pub fn argument(&mut self, edge: EdgeId, value: Value) {
        self.edges[edge.index()].1.push(value);
    }

    fn alloc(&mut self, op: Op, args: &[Value], span: Span, unwind: Unwind) -> Value {
        let v = Value::at(self.body.insts.len());
        self.body.insts.push(Instruction {
            op,
            args: Slice::store(&mut self.body.pool, args),
            unwind,
        });
        self.body.locations.push(span);
        v
    }

    pub fn param(&mut self, b: BlockId, span: Span) -> Value {
        let v = self.alloc(Op::Param, &[], span, Unwind::Infallible);
        self.blocks[b.index()].params.push(v);
        v
    }

    pub fn emit(&mut self, b: BlockId, op: Op, args: &[Value], span: Span) -> Value {
        let unwind = if op.fallible() {
            Unwind::Propagate
        } else {
            Unwind::Infallible
        };
        self.invoke(b, op, args, span, unwind)
    }

    pub fn invoke(
        &mut self,
        b: BlockId,
        op: Op,
        args: &[Value],
        span: Span,
        unwind: Unwind,
    ) -> Value {
        assert!(
            self.blocks[b.index()].end.is_none(),
            "instruction after terminator"
        );
        let v = self.alloc(op, args, span, unwind);
        self.blocks[b.index()].ops.push(v);
        v
    }

    pub fn end(&mut self, b: BlockId, term: Term, span: Span) {
        assert!(
            self.blocks[b.index()].end.replace((term, span)).is_none(),
            "duplicate terminator"
        );
    }

    pub fn op(&self, v: Value) -> Op {
        self.body.op(v)
    }

    pub fn finish(mut self) -> Result<Body, String> {
        let body = &mut self.body;
        for (i, block) in self.blocks.into_iter().enumerate() {
            let (term, span) = block
                .end
                .ok_or_else(|| format!("block {i} has no terminator"))?;
            body.blocks.push(Block {
                params: Slice::store(&mut body.pool, &block.params),
                ops: Slice::store(&mut body.pool, &block.ops),
                term,
            });
            body.ends.push(span);
        }
        for (to, values) in self.edges {
            body.edges.push(Edge {
                to,
                args: Slice::store(&mut body.pool, &values),
            });
        }
        Ok(self.body)
    }
}
