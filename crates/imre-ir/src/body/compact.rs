//! An expansion that always raises can cut off the original continuation.
//! Renumber only such edits, once per body, after *all* sites have been
//! expanded. Unwind and suspension edges count as reachability edges.
use super::*;

impl Term {
    pub(super) fn remap(self, v: impl Fn(Value) -> Value, e: impl Fn(EdgeId) -> EdgeId) -> Self {
        match self {
            Self::Jump(id) => Self::Jump(e(id)),
            Self::Branch { condition, yes, no } => Self::Branch {
                condition: v(condition),
                yes: e(yes),
                no: e(no),
            },
            Self::Return(x) => Self::Return(v(x)),
            Self::Raise { value, handler } => Self::Raise {
                value: v(value),
                handler: handler.map(e),
            },
            Self::Yield {
                value,
                resume,
                throw,
                close,
            } => Self::Yield {
                value: v(value),
                resume: e(resume),
                throw: e(throw),
                close: e(close),
            },
        }
    }
}

impl Body {
    pub(crate) fn compact(self) -> Result<(Self, Vec<Option<Value>>), String> {
        let mut todo = vec![Self::ENTRY];
        let mut blocks = vec![None; self.blocks.len()];
        let mut edges = vec![None; self.edges.len()];
        let mut values = vec![None; self.insts.len()];
        let mut edit = Builder::new();
        edit.body.generator = self.generator;
        edit.body.consumes_cursor = self.consumes_cursor;
        let mut pending = Vec::new();
        while let Some(b) = todo.pop() {
            let target = blocks.get_mut(b.index()).ok_or("invalid compacted block")?;
            if target.is_some() {
                continue;
            }
            let new = if b == Self::ENTRY { b } else { edit.block() };
            *target = Some(new);
            for &v in self.params(b) {
                values[v.index()] = Some(edit.param(new, self.span(v)));
            }
            for &v in self.ops(b) {
                let inst = self.inst(v);
                let i = edit.invoke(new, inst.op, self.args(v), self.span(v), inst.unwind);
                values[v.index()] = Some(i);
                pending.push((v, i));
            }
            for edge in self.outgoing(b) {
                if edge.index() >= edges.len() {
                    return Err("invalid compacted edge".into());
                }
                todo.push(self.target(edge));
            }
        }
        let value = |v: Value| {
            values
                .get(v.index())
                .copied()
                .flatten()
                .ok_or("use of value cut from graph")
        };
        // All definitions and targets now exist, including loop back edges.
        for b in self.blocks().filter(|b| blocks[b.index()].is_some()) {
            for id in self.outgoing(b) {
                let to = blocks[self.target(id).index()].unwrap();
                let args = self
                    .inputs(id)
                    .iter()
                    .copied()
                    .map(value)
                    .collect::<Result<Vec<_>, _>>()?;
                edges[id.index()] = Some(edit.edge(to, &args));
            }
        }
        let edge = |e: EdgeId| edges[e.index()].unwrap();
        for (old, i) in pending {
            let inst = &mut edit.body.insts[i.index()];
            let args = inst.args;
            for x in &mut edit.body.pool[args.start as usize..args.end as usize] {
                *x = value(*x)?;
            }
            if let Unwind::Handler(e) = &mut inst.unwind {
                *e = edge(*e);
            }
            if let Some(error) = self.context(old) {
                edit.set_context(i, value(error)?);
            }
        }
        for b in self.blocks() {
            if let Some(t) = blocks[b.index()] {
                let term = self.term(b);
                if let Some(x) = term.operand() {
                    value(x)?;
                }
                edit.end(
                    t,
                    term.remap(|x| values[x.index()].unwrap(), edge),
                    self.end_span(b),
                );
            }
        }
        Ok((edit.finish()?, values))
    }
}
