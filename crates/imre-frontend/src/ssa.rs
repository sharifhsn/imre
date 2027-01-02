//! Demand-driven block parameters. A name read before any write in a block
//! creates an incomplete parameter. Link it to each predecessor's final
//! definition once all control flow is present. The queue also handles loops
//! and long chains without recursive calls or copying entire environments.
use imre_ir::{BlockId, Body, Builder, EdgeId, Op, Span, Symbol, Term, Value};
use std::collections::HashMap;

#[derive(Default)]
struct State {
    end: HashMap<Symbol, Value>,
    incoming: Vec<(BlockId, EdgeId)>,
}

pub(crate) struct Ssa {
    pub builder: Builder,
    pub current: Option<BlockId>,
    states: Vec<State>,
    pending: Vec<(BlockId, Symbol, Span)>,
}

impl Ssa {
    pub fn new() -> Self {
        Self {
            builder: Builder::new(),
            current: Some(Body::ENTRY),
            states: vec![State::default()],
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

    pub fn emit(&mut self, op: Op, args: &[Value], at: Span) -> Value {
        self.builder.emit(self.here(), op, args, at)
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
    pub fn put(&mut self, key: Symbol, v: Value) {
        let b = self.here();
        self.states[b.index()].end.insert(key, v);
    }

    pub fn read(&mut self, key: Symbol, at: Span) -> Value {
        self.request(self.here(), key, at)
    }

    fn request(&mut self, block: BlockId, key: Symbol, at: Span) -> Value {
        let state = &mut self.states[block.index()];
        *state.end.entry(key).or_insert_with(|| {
            self.pending.push((block, key, at));
            self.builder.param(block, at)
        })
    }

    pub fn finish(mut self) -> Result<Body, String> {
        let mut i = 0;
        while let Some(&(block, key, at)) = self.pending.get(i) {
            if block == Body::ENTRY {
                return Err("local lacks an initial binding".into());
            }
            for j in 0..self.states[block.index()].incoming.len() {
                let (pred, edge) = self.states[block.index()].incoming[j];
                let value = self.request(pred, key, at);
                self.builder.argument(edge, value);
            }
            i += 1;
        }
        self.builder.finish()
    }
}
