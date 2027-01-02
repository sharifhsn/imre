//! Preconditions for eliding evaluation. A value being dead is insufficient.
//! If a callback, exception or mutation is possible, evaluation must remain.
use crate::{Frame, Kind};
use imre_ir::{Binary, Body, Compare, Op, Unary, Unwind, Value};

impl Frame {
    /// Proven total and free of externally visible effects in this solve.
    /// Restrict this property to closed, built-in scalar operations. A
    /// custom numeric protocol might mutate state or have an arbitrary exit.
    pub fn discardable(&self, body: &Body, v: Value) -> bool {
        if matches!(body.inst(v).unwind, Unwind::Handler(_)) {
            return false;
        }
        let args = body.args(v);
        let ints = || {
            args.iter()
                .all(|&x| self.fact(x).kind().is_some_and(Kind::integer))
        };
        let bounded_numbers = || {
            args.iter().all(|&x| {
                let fact = self.fact(x);
                match fact.kind() {
                    Some(Kind::Float) => true,
                    Some(Kind::Int | Kind::Bool) => fact.interval.word(),
                    _ => false,
                }
            })
        };
        match body.op(v) {
            Op::None
            | Op::Builtin(_)
            | Op::Bool(_)
            | Op::Int(_)
            | Op::Float(_)
            | Op::Str(_)
            | Op::Bytes(_)
            | Op::Unbound(_) => true,
            Op::ReadLocal(_) | Op::ReadName(_) => !self.fact(args[0]).has(Kind::Unbound),
            Op::Truth | Op::Unary(Unary::Not) => matches!(
                self.fact(args[0]).kind(),
                Some(Kind::Bool | Kind::Int | Kind::Float | Kind::None)
            ),
            Op::Unary(Unary::Pos | Unary::Neg) => ints() || bounded_numbers(),
            Op::Unary(_) => ints(),
            Op::Compare(
                Compare::Lt | Compare::Le | Compare::Gt | Compare::Ge | Compare::Eq | Compare::Ne,
            ) => ints() || bounded_numbers(),
            Op::Binary(op) | Op::Augment(op) if ints() => match op {
                Binary::Add
                | Binary::Sub
                | Binary::Mul
                | Binary::And
                | Binary::Or
                | Binary::Xor => true,
                Binary::Rem | Binary::FloorDiv => self.fact(args[1]).interval.excludes(0),
                _ => false,
            },
            Op::Binary(op) | Op::Augment(op) if bounded_numbers() => match op {
                Binary::Add | Binary::Sub | Binary::Mul => true,
                Binary::TrueDiv if self.fact(args[1]).kind().is_some_and(Kind::integer) => {
                    self.fact(args[1]).interval.excludes(0)
                }
                _ => false,
            },
            Op::Call if args.len() == 2 => match self.fact(args[0]).kind() {
                Some(Kind::Native(imre_ir::Builtin::Math(
                    imre_ir::native::Math::Sin | imre_ir::native::Math::Cos,
                ))) => {
                    let input = self.fact(args[1]);
                    input.kind().is_some_and(Kind::integer) && input.interval.word()
                }
                _ => false,
            },
            _ => false,
        }
    }
}
