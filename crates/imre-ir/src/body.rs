use crate::{BlockId, EdgeId, Op, Span, Value};
mod compact;
mod parameters;
pub use parameters::CopyFlow;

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
    Raise {
        value: Value,
        handler: Option<EdgeId>,
    },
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
            Self::Return(v) | Self::Raise { value: v, .. } | Self::Yield { value: v, .. } => {
                Some(v)
            }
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
            Self::Raise { handler, .. } => [handler, None, None],
            Self::Return(_) => [None; 3],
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
    /// Decided by the source scope, even when no yield is reachable.
    generator: bool,
    /// A compiler-controlled frame that consumes an unbound temporary
    /// cursor until exhaustion. Semantic analysis must prove freshness.
    consumes_cursor: bool,
    insts: Vec<Instruction>,
    locations: Vec<Span>,
    blocks: Vec<Block>,
    ends: Vec<Span>,
    edges: Vec<Edge>,
    pool: Vec<Value>,
    /// Sparse lexical active exceptions. This is an implicit argument
    /// to a user call, independent of its possible unwind destination.
    contexts: Vec<(Value, Value)>,
}

impl Body {
    pub const ENTRY: BlockId = BlockId::new(0);
    pub fn is_generator(&self) -> bool {
        self.generator
    }
    pub fn consumes_cursor(&self) -> bool {
        self.consumes_cursor
    }
    /// Test uses in all three operand spaces. Dead rows can only prevent
    /// elimination. The caller still evaluates every argument.
    pub fn reads(&self, v: Value) -> bool {
        self.contexts.iter().any(|&(_, error)| error == v)
            || self.values().any(|i| self.args(i).contains(&v))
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
    pub(crate) fn contexts(&self) -> &[(Value, Value)] {
        &self.contexts
    }
    pub fn context(&self, v: Value) -> Option<Value> {
        self.contexts
            .binary_search_by_key(&v, |&(at, _)| at)
            .ok()
            .map(|i| self.contexts[i].1)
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
    expansion: Option<Expansion>,
}

struct Expansion {
    value: Value,
    handler: Option<EdgeId>,
    reused: bool,
    context: Option<Value>,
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
        builder.body.generator = body.generator;
        builder.body.consumes_cursor = body.consumes_cursor;
        builder.body.contexts.clone_from(&body.contexts);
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

    /// Make the original function the slow arm of an entry guard.
    /// The new prefix still defines every argument and dominates the
    /// original operations. Existing value, edge and call IDs are stable.
    pub fn guard_entry(&mut self) -> Result<BlockId, String> {
        if self.edges.iter().any(|(b, _)| *b == Body::ENTRY) {
            return Err("cannot guard a re-entered entry block".into());
        }
        let entry = &mut self.blocks[Body::ENTRY.index()];
        let old = Draft {
            params: vec![],
            ops: std::mem::take(&mut entry.ops),
            end: entry.end.take(),
        };
        let next = BlockId::at(self.blocks.len());
        self.blocks.push(old);
        Ok(next)
    }

    /// Leave the prefix through `value` in its original block with an
    /// open terminator. Move the suffix and outgoing edges intact. In
    /// particular, projections restricted to an incoming edge can stay
    /// at the beginning of the original block.
    pub fn split_after(&mut self, block: BlockId, value: Value) -> BlockId {
        let b = &mut self.blocks[block.index()];
        let i = b
            .ops
            .iter()
            .position(|&v| v == value)
            .expect("missing split point");
        let suffix = Draft {
            params: vec![],
            ops: b.ops.split_off(i + 1),
            end: b.end.take(),
        };
        let next = BlockId::at(self.blocks.len());
        self.blocks.push(suffix);
        next
    }

    pub fn open_call(&mut self, block: BlockId, value: Value) -> Result<BlockId, String> {
        let inst = self.body.inst(value);
        if !matches!(inst.op, Op::Call | Op::CallNamed(_)) {
            return Err("expected a call".into());
        }
        self.open_operation(block, value)
    }

    /// Replace a value-producing operation by explicit control flow.
    /// Arguments remain before the split. Uses refer to the continuation
    /// parameter. Work backwards for edits in the same original block.
    pub fn open_operation(&mut self, block: BlockId, value: Value) -> Result<BlockId, String> {
        let inst = self.body.inst(value);
        if (matches!(inst.unwind, Unwind::Handler(_)) || self.body.context(value).is_some())
            && self
                .expansion
                .as_ref()
                .is_none_or(|scope| scope.value != value)
        {
            return Err("protected operation requires a scoped expansion".into());
        }
        if inst.op == Op::Param || !self.blocks[block.index()].ops.contains(&value) {
            return Err("expected an operation in the supplied block".into());
        }
        let continuation = self.split_after(block, value);
        self.blocks[block.index()].ops.pop();
        self.blocks[continuation.index()].params.push(value);
        self.forget_context(value);
        self.body.insts[value.index()] = Instruction {
            op: Op::Param,
            args: Slice { start: 0, end: 0 },
            unwind: Unwind::Infallible,
        };
        Ok(continuation)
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
                generator: false,
                consumes_cursor: false,
                insts: vec![],
                locations: vec![],
                blocks: vec![],
                ends: vec![],
                edges: vec![],
                pool: vec![],
                contexts: vec![],
            },
            expansion: None,
            blocks: vec![Draft::default()],
            edges: vec![],
        }
    }

    /// Source-level yields in dead statements still change the call ABI.
    pub fn mark_generator(&mut self) {
        self.body.generator = true;
    }

    /// The sole positional input is consumed by an implicit loop. This
    /// records a source ownership boundary, not an unconditional close.
    pub fn consume_cursor(&mut self) {
        self.body.consumes_cursor = true;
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

    /// Replace an operation by a subgraph evaluated in the original
    /// exception environment. Every generated failure sees the locals as
    /// they were before the operation. A handler belongs to one instruction
    /// so only its first use can keep the old edge ID.
    pub fn expand<T>(
        &mut self,
        value: Value,
        apply: impl FnOnce(&mut Self) -> Result<T, String>,
    ) -> Result<T, String> {
        assert!(self.expansion.is_none());
        self.expansion = Some(Expansion {
            value,
            context: self.body.context(value),
            handler: match self.body.inst(value).unwind {
                Unwind::Handler(e) => Some(e),
                _ => None,
            },
            reused: false,
        });
        let result = apply(self);
        let scope = self.expansion.take().unwrap();
        if result.is_ok() && scope.handler.is_some() && !scope.reused {
            return Err(format!("expansion of {value:?} dropped its handler"));
        }
        result
    }

    fn inherited_handler(&mut self) -> Option<EdgeId> {
        let Expansion {
            handler: Some(edge),
            reused,
            ..
        } = self.expansion.as_mut()?
        else {
            return None;
        };
        if !std::mem::replace(reused, true) {
            return Some(*edge);
        }
        let copy = EdgeId::at(self.edges.len());
        self.edges.push(self.edges[edge.index()].clone());
        Some(copy)
    }

    pub fn emit(&mut self, b: BlockId, op: Op, args: &[Value], span: Span) -> Value {
        let unwind = if op.fallible() {
            self.inherited_handler()
                .map_or(Unwind::Propagate, Unwind::Handler)
        } else {
            Unwind::Infallible
        };
        self.emit_scoped(b, op, args, span, unwind)
    }

    /// Catch an operation inside an expansion. Keep the caller's active
    /// exception visible to any implicit calls made by the operation.
    pub fn catch(
        &mut self,
        b: BlockId,
        op: Op,
        args: &[Value],
        span: Span,
        handler: EdgeId,
    ) -> Value {
        self.emit_scoped(b, op, args, span, Unwind::Handler(handler))
    }

    /// Continue propagation to the handler outside the expansion with a
    /// distinct edge carrying the original local values.
    pub fn propagate(&mut self, b: BlockId, value: Value, span: Span) {
        let handler = self.inherited_handler();
        self.end(b, Term::Raise { value, handler }, span);
    }

    /// Fail an expanded operation, keeping the enclosing exception edge
    /// and the current handler context, just like an explicit raise.
    pub fn raise_message(
        &mut self,
        b: BlockId,
        kind: crate::ErrorClass,
        message: crate::Symbol,
        span: Span,
    ) {
        let class = self.emit(b, Op::Builtin(crate::Builtin::Error(kind)), &[], span);
        let message = self.emit(b, Op::Str(message), &[], span);
        let err = self.emit(b, Op::Call, &[class, message], span);
        self.propagate(b, err, span);
    }

    fn emit_scoped(
        &mut self,
        b: BlockId,
        op: Op,
        args: &[Value],
        span: Span,
        unwind: Unwind,
    ) -> Value {
        let v = self.invoke(b, op, args, span, unwind);
        if op.can_observe_context()
            && let Some(error) = self.expansion.as_ref().and_then(|scope| scope.context)
        {
            self.set_context(v, error);
        }
        v
    }

    pub fn set_context(&mut self, v: Value, error: Value) {
        assert!(self.body.contexts.last().is_none_or(|&(at, _)| at < v));
        self.body.contexts.push((v, error));
    }
    fn forget_context(&mut self, v: Value) {
        if let Ok(i) = self.body.contexts.binary_search_by_key(&v, |&(at, _)| at) {
            self.body.contexts.remove(i);
        }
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
        if matches!(term, Term::Yield { .. }) {
            self.mark_generator();
        }
        assert!(
            self.blocks[b.index()].end.replace((term, span)).is_none(),
            "duplicate terminator"
        );
    }

    pub fn op(&self, v: Value) -> Op {
        self.body.op(v)
    }

    /// Keep the original global read and its exceptional edge, removing
    /// only the fallback operand after proving the binding present.
    pub fn require_global(&mut self, v: Value) -> Result<(), String> {
        let inst = &mut self.body.insts[v.index()];
        if !matches!(inst.op, Op::LoadGlobal(_)) || inst.args.end - inst.args.start != 1 {
            return Err("expected a global read with a fallback".into());
        }
        inst.args.end = inst.args.start;
        Ok(())
    }

    /// Switch only the output contract. Leave operand and exception
    /// edges untouched, including the location of the original call.
    pub fn pull(&mut self, call: Value) -> Result<(), String> {
        let op = &mut self.body.insts[call.index()].op;
        *op = Op::Pull(match *op {
            Op::Call => None,
            Op::CallNamed(k) => Some(k),
            _ => return Err("expected iterable producer".into()),
        });
        Ok(())
    }

    /// Fold a single-use unary call into its comparison. Callers prove
    /// that the inputs are scalar, with no intervening effects. Preserve
    /// the location of the potentially raising computation.
    pub fn fuse_predicate(&mut self, call: Value, consumer: Value, op: Op) -> Result<(), String> {
        let (Op::Call, [_, source]) = (self.body.op(call), self.body.args(call)) else {
            return Err("expected unary call".into());
        };
        if !matches!(self.body.op(consumer), Op::Compare(_))
            || [call, consumer].iter().any(|&v| {
                self.body.inst(v).unwind != Unwind::Propagate || self.body.context(v).is_some()
            })
        {
            return Err("expected propagating scalar comparison".into());
        }
        let source = *source;
        let reverse = self.body.args(consumer)[1] == call;
        self.forward(call, source, consumer)?;
        let inst = &mut self.body.insts[consumer.index()];
        inst.op = op;
        if reverse {
            self.body.pool[inst.args.start as usize..inst.args.end as usize].reverse();
        }
        self.body.locations[consumer.index()] = self.body.locations[call.index()];
        Ok(())
    }

    /// Redirect a proved single operand and retire its original producer.
    /// Keep row IDs and source locations stable for independent rewrites.
    /// A local handler edge cannot be silently orphaned.
    pub fn forward(
        &mut self,
        producer: Value,
        source: Value,
        consumer: Value,
    ) -> Result<(), String> {
        let inst = self.body.inst(producer);
        if matches!(inst.unwind, Unwind::Handler(_)) || matches!(inst.op, Op::Param) {
            return Err("cannot retire a parameter or a local handler".into());
        }
        let args = self.body.inst(consumer).args;
        let inputs = &mut self.body.pool[args.start as usize..args.end as usize];
        let Some(arg) = inputs.iter_mut().find(|v| **v == producer) else {
            return Err("missing use of forwarded definition".into());
        };
        *arg = source;
        self.forget_context(producer);
        self.body.insts[producer.index()] = Instruction {
            op: Op::None,
            args: Slice { start: 0, end: 0 },
            unwind: Unwind::Infallible,
        };
        Ok(())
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

/// Clone a closed continuation under a semantic guard. The common
/// prefix, including evaluation of the tested input, executes once.
/// Retain all existing value IDs on the residual path. Call routes for
/// the new values will be selected by ordinary context specialization.
impl Body {
    pub fn guard_index(&self, input: Value, max: u32) -> Result<Option<Self>, String> {
        let entry = Self::ENTRY;
        let cut = if self.params(entry).contains(&input) {
            0
        } else if let Some(i) = self.ops(entry).iter().position(|&v| v == input) {
            i + 1
        } else {
            return Ok(None);
        };
        if !self.contexts.is_empty()
            || self.edges().any(|e| self.target(e) == entry)
            || self
                .values()
                .any(|v| matches!(self.inst(v).unwind, Unwind::Handler(_)))
            || self.is_generator()
        {
            return Ok(None);
        }
        let copied = |b| {
            if b == entry {
                &self.ops(entry)[cut..]
            } else {
                self.ops(b)
            }
        };
        // A cloned definition would need to share the source declaration's
        // class/default/cell identity. Leave these outside versioned tails.
        if self.blocks().flat_map(copied).any(|&v| {
            matches!(
                self.op(v),
                Op::Function(_) | Op::Class(_) | Op::Cell(_) | Op::FitsIndex(_)
            )
        }) {
            return Ok(None);
        }

        let mut edit = Builder::edit(self);
        let residual = edit.block();
        edit.blocks[residual.index()].ops = edit.blocks[entry.index()].ops.split_off(cut);
        edit.blocks[residual.index()].end = edit.blocks[entry.index()].end.take();
        let blocks: Vec<_> = self.blocks().map(|_| edit.block()).collect();
        let pass = blocks[entry.index()];
        let loc = self.span(input);
        let guarded = edit.param(pass, loc);
        let mut values: Vec<_> = self.values().collect();
        values[input.index()] = guarded;
        // Allocate IDs before rewriting any argument, including back edges.
        let mut pending = Vec::new();
        for b in self.blocks() {
            let target = blocks[b.index()];
            if b != entry {
                for &v in self.params(b) {
                    values[v.index()] = edit.param(target, self.span(v));
                }
            }
            for &v in copied(b) {
                let op = self.inst(v);
                let new = edit.invoke(target, op.op, self.args(v), self.span(v), op.unwind);
                values[v.index()] = new;
                pending.push(new);
            }
        }
        let val = |v: Value| values[v.index()];
        for v in pending {
            let args = edit.body.insts[v.index()].args;
            for v in &mut edit.body.pool[args.start as usize..args.end as usize] {
                *v = val(*v);
            }
        }
        let edges: Vec<_> = self
            .edges()
            .map(|e| {
                let args = self.inputs(e).iter().copied().map(val).collect::<Vec<_>>();
                edit.edge(blocks[self.target(e).index()], &args)
            })
            .collect();
        let edge = |e: EdgeId| edges[e.index()];
        for b in self.blocks() {
            let term = self.term(b).remap(val, edge);
            edit.end(blocks[b.index()], term, self.end_span(b));
        }
        let condition = edit.emit(entry, Op::FitsIndex(max), &[input], loc);
        let yes = edit.edge(pass, &[input]);
        let no = edit.edge(residual, &[]);
        edit.end(entry, Term::Branch { condition, yes, no }, loc);
        edit.finish().map(Some)
    }
}
