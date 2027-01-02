//! CPython 3.14 switches from integer addition to compensated binary64
//! addition *after* the first mixed addition. Preserve that transition,
//! empty-iterator results, checked integer conversions and signed zero.
//! Express the arithmetic in the common IR so fast-math cannot slip in.
use super::jump;
use imre_ir::{
    Binary, BlockId, Builder, Builtin, Compare, Op, Span, Symbol, Term, Unary, Value,
    VerifiedProgram,
};

#[derive(Clone, Copy)]
pub(super) enum Start {
    Float,
    Word,
    Checked,
}
#[derive(Clone, Copy)]
pub(crate) struct Literals {
    pub zero: Symbol,
    max: Symbol,
}
impl Literals {
    pub fn new(p: &mut VerifiedProgram) -> Self {
        Self {
            zero: p.intern("0"),
            max: p.intern("9223372036854775807"),
        }
    }
}

struct Arithmetic<'a> {
    e: &'a mut Builder,
    loc: Span,
}
impl Arithmetic<'_> {
    fn unary(&mut self, b: BlockId, op: Builtin, x: Value) -> Value {
        let f = self.e.emit(b, Op::Builtin(op), &[], self.loc);
        self.e.emit(b, Op::Call, &[f, x], self.loc)
    }
    fn bin(&mut self, b: BlockId, op: Binary, x: Value, y: Value) -> Value {
        self.e.emit(b, Op::Binary(op), &[x, y], self.loc)
    }
    fn step(
        &mut self,
        b: BlockId,
        it: Value,
        exhausted: BlockId,
        args: &[Value],
    ) -> (BlockId, Value) {
        let s = self.e.emit(b, Op::Advance, &[it], self.loc);
        let condition = self.e.emit(b, Op::Ready, &[s], self.loc);
        let live = self.e.block();
        let yes = self.e.edge(live, &[]);
        let no = self.e.edge(exhausted, args);
        self.e.end(b, Term::Branch { condition, yes, no }, self.loc);
        let item = self.e.emit(live, Op::Item, &[s], self.loc);
        (live, item)
    }
}

impl Start {
    pub(super) fn expand(
        self,
        e: &mut Builder,
        entry: BlockId,
        exit: BlockId,
        [it, seed]: [Value; 2],
        constants: Literals,
        loc: Span,
    ) {
        use Binary::{Add, And, Sub};
        let mut w = Arithmetic { e, loc };
        let zero = w.e.emit(entry, Op::Float(constants.zero), &[], loc);
        let (first, init) = match self {
            Self::Float => (entry, seed),
            Self::Word | Self::Checked => {
                let (b, x) = w.step(entry, it, exit, &[seed]);
                let init = w.bin(b, Add, seed, x);
                (b, init)
            }
        };
        let head = w.e.block();
        let hi = w.e.param(head, loc);
        let lo = w.e.param(head, loc);
        jump(w.e, first, head, &[init, zero], loc);
        let finish = w.e.block();
        let (live, item) = w.step(head, it, finish, &[]);
        let x = w.unary(live, Builtin::Float, item);
        let next = w.bin(live, Add, hi, x);
        let left = w.unary(live, Builtin::Abs, hi);
        let right = w.unary(live, Builtin::Abs, x);
        let condition =
            w.e.emit(live, Op::Compare(Compare::Ge), &[left, right], loc);
        // Order the residual subtraction by magnitude without reordering
        // the actual sum. Both paths feed one error accumulator.
        let residual = w.e.block();
        let large = w.e.param(residual, loc);
        let small = w.e.param(residual, loc);
        let yes = w.e.edge(residual, &[hi, x]);
        let no = w.e.edge(residual, &[x, hi]);
        w.e.end(live, Term::Branch { condition, yes, no }, loc);
        let diff = w.bin(residual, Sub, large, next);
        let lost = w.bin(residual, Add, diff, small);
        let carry = w.bin(residual, Add, lo, lost);
        jump(w.e, residual, head, &[next, carry], loc);

        let changed = w.e.emit(finish, Op::Truth, &[lo], loc);
        let finite = w.unary(finish, Builtin::Math(imre_ir::native::Math::IsFinite), lo);
        let mut condition = w.bin(finish, And, changed, finite);
        // CPython uses ordinary addition when the initial integer
        // does not fit in Py_ssize_t. The high part already is that sum.
        if matches!(self, Self::Checked) {
            let max = w.e.emit(finish, Op::Int(constants.max), &[], loc);
            let min = w.e.emit(finish, Op::Unary(Unary::Invert), &[max], loc);
            let lower =
                w.e.emit(finish, Op::Compare(Compare::Le), &[min, seed], loc);
            let upper =
                w.e.emit(finish, Op::Compare(Compare::Le), &[seed, max], loc);
            let word = w.bin(finish, And, lower, upper);
            condition = w.bin(finish, And, condition, word);
        }
        let correct = w.e.block();
        let yes = w.e.edge(correct, &[]);
        let no = w.e.edge(exit, &[hi]);
        w.e.end(finish, Term::Branch { condition, yes, no }, loc);
        let result = w.bin(correct, Add, hi, lo);
        jump(w.e, correct, exit, &[result], loc);
    }
}
