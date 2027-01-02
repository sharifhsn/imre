//! Demand-driven block parameters. A name read before any write in a block
//! creates an incomplete parameter. Link it to each predecessor's final
//! definition once all control flow is present. The queue also handles loops
//! and long chains without recursive calls or copying entire environments.
use imre_ir::{BlockId, Body, Builder, EdgeId, Op, Resume, Span, Symbol, Term, Unwind, Value};
use std::collections::HashMap;
use ty_python_core::FileScopeId;

/// Classes and eager comprehensions share a runtime frame but retain
/// distinct lexical definitions, even along exceptional edges.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub(super) enum Binding {
    Local(Symbol),
    Scoped(FileScopeId, Symbol),
}

impl From<Symbol> for Binding {
    fn from(name: Symbol) -> Self {
        Self::Local(name)
    }
}

#[derive(Default)]
struct State {
    end: HashMap<Binding, Value>,
    incoming: Vec<(BlockId, EdgeId)>,
}

/// Earlier bindings are needed only for an unwind edge followed by a
/// write in the same block. Log overwritten values, never clone an
/// environment at each instruction. A missing prior value is a read
/// of the block's incoming parameter, even if the block later writes it.
#[derive(Default)]
struct History {
    edits: Vec<(Binding, Option<Value>)>,
    incoming: HashMap<Binding, Value>,
}

pub(crate) struct Ssa {
    pub builder: Builder,
    pub current: Option<BlockId>,
    states: Vec<State>,
    handlers: Vec<Option<BlockId>>,
    pub active: Vec<Value>,
    snapshots: HashMap<EdgeId, usize>,
    history: HashMap<BlockId, History>,
    pending: Vec<(BlockId, Binding, Span)>,
}

impl Ssa {
    pub fn new() -> Self {
        Self {
            builder: Builder::new(),
            current: Some(Body::ENTRY),
            states: vec![State::default()],
            handlers: vec![],
            active: vec![],
            snapshots: HashMap::new(),
            history: HashMap::new(),
            pending: vec![],
        }
    }

    pub fn block(&mut self) -> BlockId {
        self.states.push(State::default());
        self.builder.block()
    }

    pub fn here(&self) -> BlockId {
        self.current.expect("no live continuation")
    }

    pub fn enter(&mut self, block: BlockId) {
        assert!(self.current.replace(block).is_none());
    }

    pub fn protect(&mut self) {
        // A pure protected body needs no dead handler block.
        self.handlers.push(None);
    }
    pub fn handler(&mut self) -> Option<BlockId> {
        self.handlers.pop().expect("unbalanced protected region")
    }
    fn unwind(&mut self) -> Option<EdgeId> {
        let target = match *self.handlers.last()? {
            Some(block) => block,
            None => {
                let block = self.block();
                *self.handlers.last_mut().unwrap() = Some(block);
                block
            }
        };
        Some(self.edge(target, &[]))
    }
    pub fn raise(&mut self, value: Value, at: Span) {
        let handler = self.unwind();
        self.terminate(Term::Raise { value, handler }, at);
    }
    pub fn emit(&mut self, op: Op, args: &[Value], at: Span) -> Value {
        let b = self.here();
        let v = if op.fallible()
            && let Some(edge) = self.unwind()
        {
            let offset = self.history.entry(b).or_default().edits.len();
            self.snapshots.insert(edge, offset);
            self.builder.invoke(b, op, args, at, Unwind::Handler(edge))
        } else {
            self.builder.emit(b, op, args, at)
        };
        if op.can_observe_context()
            && let Some(&pending) = self.active.last()
        {
            self.builder.set_context(v, pending);
        }
        v
    }

    pub fn terminate(&mut self, term: Term, at: Span) {
        self.builder.end(self.here(), term, at);
        self.current = None;
    }

    fn edge(&mut self, block: BlockId, values: &[Value]) -> EdgeId {
        let from = self.here();
        let edge = self.builder.edge(block, values);
        self.states[block.index()].incoming.push((from, edge));
        edge
    }

    pub fn jump(&mut self, to: BlockId, args: &[Value], at: Span) {
        let edge = self.edge(to, args);
        self.terminate(Term::Jump(edge), at);
    }

    /// All three edges see the bindings at the yield. Throw and close
    /// inject an exception at that point, so the existing lexical unwind
    /// stack owns finally clauses and handler selection on every route.
    fn yield_edges(&mut self, value: Value, at: Span) -> [BlockId; 3] {
        let next = self.block();
        let error = self.block();
        let exit = self.block();
        let resume = self.edge(next, &[]);
        let throw = self.edge(error, &[]);
        let close = self.edge(exit, &[]);
        self.terminate(
            Term::Yield {
                value,
                resume,
                throw,
                close,
            },
            at,
        );
        [next, error, exit]
    }

    pub fn suspend(&mut self, value: Value, at: Span) -> Value {
        let [next, error, exit] = self.yield_edges(value, at);
        for b in [error, exit] {
            self.enter(b);
            let exception = self.emit(Op::Exception, &[], at);
            self.raise(exception, at);
        }
        self.enter(next);
        self.emit(Op::Sent, &[], at)
    }

    /// PEP 380. Iterate the original operand once. Each drive either
    /// yields another item, finishes the expression, or raises through
    /// the containing lexical handler. A completion is never an item.
    pub fn delegate(&mut self, cursor: Value, observed: bool, at: Span) -> Value {
        let send = self.block();
        let suspend = self.block();
        let done = self.block();
        let input = self.builder.param(send, at);
        let item = self.builder.param(suspend, at);
        let result = self.builder.param(done, at);
        let seed = self.emit(Op::None, &[], at);
        self.jump(send, &[seed], at);

        self.enter(suspend);
        let [next, error, exit] = self.yield_edges(item, at);
        self.enter(next);
        let sent = self.emit(Op::Sent, &[], at);
        self.jump(send, &[sent], at);

        self.enter(exit);
        let exception = self.emit(Op::Exception, &[], at);
        self.emit(Op::CloseDelegate, &[cursor], at);
        self.raise(exception, at);

        for (block, channel) in [(send, Resume::Send), (error, Resume::Throw)] {
            self.enter(block);
            let payload = match channel {
                Resume::Send => input,
                Resume::Throw => self.emit(Op::Exception, &[], at),
            };
            let step = self.emit(Op::Delegate(channel), &[cursor, payload], at);
            let ready = self.emit(Op::Ready, &[step], at);
            let yielded = self.block();
            let exhausted = self.block();
            self.branch(ready, yielded, exhausted, at);
            self.enter(yielded);
            let value = self.emit(Op::Item, &[step], at);
            self.jump(suspend, &[value], at);
            self.enter(exhausted);
            // A statement consumes the entire iterator, but has no use
            // for the value supplied by the final StopIteration.
            let value = if observed {
                self.emit(Op::Completion, &[step], at)
            } else {
                self.emit(Op::None, &[], at)
            };
            self.jump(done, &[value], at);
        }
        self.enter(done);
        result
    }

    pub fn branch(&mut self, condition: Value, yes: BlockId, no: BlockId, at: Span) {
        let yes = self.edge(yes, &[]);
        let no = self.edge(no, &[]);
        self.terminate(Term::Branch { condition, yes, no }, at);
    }

    pub fn choose(
        &mut self,
        value: Value,
        yes: BlockId,
        no: BlockId,
        carry: Option<BlockId>,
        at: Span,
    ) {
        let condition = self.emit(Op::Truth, &[value], at);
        let payload = |target| {
            if Some(target) == carry {
                std::slice::from_ref(&value)
            } else {
                &[][..]
            }
        };
        let yes = self.edge(yes, payload(yes));
        let no = self.edge(no, payload(no));
        self.terminate(Term::Branch { condition, yes, no }, at);
    }
    pub fn put(&mut self, key: impl Into<Binding>, v: Value) {
        let key = key.into();
        let b = self.here();
        let old = self.states[b.index()].end.insert(key, v);
        if let Some(log) = self.history.get_mut(&b) {
            log.edits.push((key, old));
        }
    }

    pub fn read(&mut self, key: impl Into<Binding>, at: Span) -> Value {
        self.request(self.here(), key.into(), at)
    }

    fn request(&mut self, block: BlockId, key: Binding, at: Span) -> Value {
        let state = &mut self.states[block.index()];
        *state.end.entry(key).or_insert_with(|| {
            self.pending.push((block, key, at));
            self.builder.param(block, at)
        })
    }

    fn on_edge(&mut self, block: BlockId, edge: EdgeId, key: Binding, at: Span) -> Value {
        if let Some(&cut) = self.snapshots.get(&edge) {
            let log = self.history.get_mut(&block).unwrap();
            if let Some(&(_, old)) = log.edits[cut..].iter().find(|(n, _)| *n == key) {
                return old.unwrap_or_else(|| {
                    *log.incoming.entry(key).or_insert_with(|| {
                        self.pending.push((block, key, at));
                        self.builder.param(block, at)
                    })
                });
            }
        }
        self.request(block, key, at)
    }
    pub fn finish(mut self) -> Result<Body, String> {
        let mut i = 0;
        while let Some(&(block, key, at)) = self.pending.get(i) {
            if block == Body::ENTRY {
                return Err("local lacks an initial binding".into());
            }
            for j in 0..self.states[block.index()].incoming.len() {
                let (pred, edge) = self.states[block.index()].incoming[j];
                let value = self.on_edge(pred, edge, key, at);
                self.builder.argument(edge, value);
            }
            i += 1;
        }
        self.builder.finish_source()
    }
}
