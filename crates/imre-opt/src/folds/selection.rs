//! A first-item seed avoids a sentinel or nullable accumulator. A key
//! projection is evaluated once per observed item, including singletons.
//! Keep both the item and its projection on the back edge. Strict order
//! preserves the first occurrence on ties (including unordered floats).
use super::{Walker, jump};
use imre_ir::{
    BlockId, Body, Builder, Builtin, Compare, ErrorClass, Op, Span, Symbol, Term, Value,
    VerifiedProgram, native::Extremum,
};

pub(crate) struct Selection {
    order: Compare,
    args: Extremum,
    empty: Symbol,
}

pub(crate) fn resolve(
    p: &mut VerifiedProgram,
    op: Builtin,
    body: &Body,
    v: Value,
) -> Option<Selection> {
    let keys = match body.op(v) {
        Op::Call => &[][..],
        Op::CallNamed(names) => p.keywords[names.index()].as_slice(),
        _ => return None,
    };
    if !matches!(op, Builtin::Min | Builtin::Max) {
        return None;
    }
    let operands = &body.args(v)[1..];
    let args = Extremum::bind(p, op, operands.len(), keys).ok()?;
    let (order, msg) = if op == Builtin::Min {
        (Compare::Lt, "min() iterable argument is empty")
    } else {
        (Compare::Gt, "max() iterable argument is empty")
    };
    Some(Selection {
        order,
        args,
        empty: p.intern(msg),
    })
}

#[derive(Clone, Copy)]
struct Candidate {
    item: Value,
    key: Option<Value>,
}
impl Candidate {
    fn rank(self) -> Value {
        self.key.unwrap_or(self.item)
    }
    fn args(self) -> ([Value; 2], usize) {
        (
            [self.item, self.rank()],
            1 + usize::from(self.key.is_some()),
        )
    }
}

impl Walker<'_> {
    fn candidate(&mut self, b: BlockId, item: Value, key: Option<Value>) -> Candidate {
        let key = key.map(|f| self.e.emit(b, Op::Call, &[f, item], self.loc));
        Candidate { item, key }
    }
    fn best(&mut self, b: BlockId, key: Option<Value>) -> Candidate {
        let item = self.e.param(b, self.loc);
        let key = key.map(|_| self.e.param(b, self.loc));
        Candidate { item, key }
    }
    fn select(
        &mut self,
        b: BlockId,
        current: Candidate,
        new: Candidate,
        order: Compare,
        next: BlockId,
    ) {
        let cmp = self.e.emit(
            b,
            Op::Compare(order),
            &[new.rank(), current.rank()],
            self.loc,
        );
        let condition = self.e.emit(b, Op::Truth, &[cmp], self.loc);
        let (a, n) = new.args();
        let (old, m) = current.args();
        let yes = self.e.edge(next, &a[..n]);
        let no = self.e.edge(next, &old[..m]);
        self.e.end(b, Term::Branch { condition, yes, no }, self.loc);
    }
}

impl Selection {
    pub(crate) fn apply(
        self,
        e: &mut Builder,
        b: BlockId,
        exit: BlockId,
        args: &[Value],
        loc: Span,
    ) {
        let mut w = Walker { e, loc };
        let args = &args[1..];
        let inputs = &args[..self.args.positional];
        let default = self.args.default.map(|i| args[i]);
        if let Some(key) = self.args.key.map(|i| args[i]) {
            // The optional callback may be rebound through a wrapper.
            // Specialize the loop outside the iteration, not at each item.
            let none = w.e.emit(b, Op::None, &[], loc);
            let condition = w.e.emit(b, Op::Compare(Compare::Is), &[key, none], loc);
            let identity = w.e.block();
            let mapped = w.e.block();
            let yes = w.e.edge(identity, &[]);
            let no = w.e.edge(mapped, &[key]);
            w.e.end(b, Term::Branch { condition, yes, no }, loc);
            let key = w.e.param(mapped, loc);
            self.scan(&mut w, identity, exit, inputs, default, None);
            self.scan(&mut w, mapped, exit, inputs, default, Some(key));
        } else {
            self.scan(&mut w, b, exit, inputs, default, None);
        }
    }
    fn scan(
        &self,
        w: &mut Walker<'_>,
        mut b: BlockId,
        exit: BlockId,
        inputs: &[Value],
        default: Option<Value>,
        key: Option<Value>,
    ) {
        let loc = w.loc;
        if inputs.len() > 1 {
            let mut best = w.candidate(b, inputs[0], key);
            for &x in &inputs[1..] {
                let candidate = w.candidate(b, x, key);
                let next = w.e.block();
                w.select(b, best, candidate, self.order, next);
                b = next;
                best = w.best(b, key);
            }
            jump(w.e, b, exit, &[best.item], loc);
            return;
        }

        let iter = w.e.emit(b, Op::Iter, inputs, loc);
        let empty = w.e.block();
        let (first, item) = w.step(b, iter, empty, &[]);
        if let Some(x) = default {
            jump(w.e, empty, exit, &[x], loc);
        } else {
            w.e.raise_message(empty, ErrorClass::ValueError, self.empty, loc);
        }
        let init = w.candidate(first, item, key);
        let head = w.e.block();
        let (args, n) = init.args();
        jump(w.e, first, head, &args[..n], loc);
        let best = w.best(head, key);
        let (live, item) = w.step(head, iter, exit, &[best.item]);
        let candidate = w.candidate(live, item, key);
        w.select(live, best, candidate, self.order, head);
    }
}
