//! Normal-return relations in the current SSA revision. A result can be
//! the *same object* as one formal even if the body mutates it, can fail,
//! or may never terminate. Only a stricter proof permits omitting payloads.

use crate::{Call, Choices, Frame, Input, Kind};
use imre_ir::{Body, Op, Term, Value};

#[derive(Clone, Copy, Debug)]
pub(crate) struct Returned {
    formal: Value,
    index: u32,
    passthrough: bool,
}

impl Frame {
    pub(crate) fn find_return(&self, body: &Body) -> Option<Returned> {
        if body.is_generator() {
            return None;
        }
        // Use structural origins on *every* return. A currently dead
        // branch can acquire incoming values as the solver iterates.
        let mut exits = body.blocks().filter_map(|b| match body.term(b) {
            Term::Return(v) => Some(self.origin(v)),
            _ => None,
        });
        let formal = exits.next()?;
        let index = body.params(Body::ENTRY).iter().position(|&v| v == formal)?;
        if exits.any(|other| other != formal) {
            return None;
        }
        let matches = |v| self.origin(v) == formal;
        let passthrough = body.values().all(|v| {
            !body.context(v).is_some_and(matches)
                && (matches!(body.op(v), Op::ReadLocal(_) | Op::ReadName(_))
                    || !body.args(v).iter().copied().any(matches))
        }) && body.blocks().all(|b| {
            let term = body.term(b);
            matches!(term, Term::Return(_)) || !term.operand().is_some_and(matches)
        }) && body.edges().all(|e| {
            body.inputs(e)
                .iter()
                .zip(body.params(body.target(e)))
                .all(|(&src, &dst)| !matches(src) || matches(dst))
        });
        Some(Returned {
            formal,
            index: index as u32,
            passthrough,
        })
    }

    /// At an ordinary call this refers to an already evaluated actual in
    /// the caller. A default or implicitly bound argument needs its own ABI.
    pub fn returned_value(&self, call: &Call) -> Option<Value> {
        if matches!(call.target, Kind::Class(_)) {
            return None;
        }
        let input = call.inputs.get(self.returned?.index as usize)?;
        match *input {
            Input::Value(v) => Some(v),
            _ => None,
        }
    }

    /// One indirect consumer (map, constructor, packed or default input)
    /// invalidates payload erasure for the whole implementation.
    pub(crate) fn require_result(&mut self) {
        if let Some(r) = &mut self.returned {
            r.passthrough = false;
        }
    }

    /// A parametric argument can serve arbitrarily many shapes in the
    /// same body. Do not generate versions for a widened passthrough.
    pub fn erased_return(&self) -> Option<Value> {
        let r = self.returned?;
        if r.passthrough
            && (matches!(self.fact(r.formal).kinds, Choices::Unknown)
                || matches!(self.fact(r.formal).sites, Choices::Unknown))
        {
            Some(r.formal)
        } else {
            None
        }
    }

    pub fn erased_copy(&self, v: Value) -> bool {
        self.erased_return().is_some_and(|f| f == self.origin(v))
    }
}
