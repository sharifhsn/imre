//! Conditional repeatability. Given the same live inputs and a previous
//! normal return, evaluating a region again yields the same result with
//! no outside effects. This does *not* justify speculating a computation,
//! deleting its first execution or reusing freshly allocated identities.
mod inputs;
use crate::{Analysis, Kind, Member, Observation, Place, Site};
use imre_ir::{BlockId, Body, Builtin, Compare, Func, Op, Program, Term, Unwind, Value};
pub use inputs::KeyPart;

impl Observation {
    /// Private initialization belongs to the producing instruction.
    /// Other writes and cursor movement require a region-local proof.
    pub(crate) fn barrier(self, origin: Site) -> bool {
        match self {
            Self::Read(_) | Self::Allocate(_) | Self::Raise | Self::RaiseStop => false,
            Self::Write(
                Place::Element(s)
                | Place::Component(s, _)
                | Place::Key(s)
                | Place::Receiver(s)
                | Place::IteratorSource(s)
                | Place::Lane(s, _),
            ) => origin != s && s.producer() != Some(origin),
            _ => true,
        }
    }
}

pub struct Replay<'a> {
    p: &'a Program,
    a: &'a Analysis,
    safe: Vec<bool>,
}
impl<'a> Replay<'a> {
    /// Reuse the actual post-binding call graph. A recursive component
    /// remains unknown, as does any caller relying on such a component.
    pub fn new(p: &'a Program, a: &'a Analysis) -> Self {
        let mut result = Self {
            p,
            a,
            safe: vec![false; a.frames.len()],
        };
        for component in &a.calls.order {
            if !component.recursive
                && component.callees.iter().all(|group| {
                    a.calls.order[group.index()]
                        .members
                        .iter()
                        .all(|&f| result.safe[f.index()])
                })
            {
                let f = component.members[0];
                let blocks = p.function(f).body.blocks().filter(|&b| a.frame(f).live(b));
                result.safe[f.index()] =
                    !p.function(f).body.is_generator() && result.check(f, blocks, |_| true);
            }
        }
        result
    }

    pub fn function(&self, f: Func) -> bool {
        self.safe[f.index()]
    }

    /// A borrowed object can be read, but must never be advanced or
    /// updated. Local mutations must target a *definition*, not merely
    /// an allocation site which could also describe a previous instance.
    pub fn region(&self, f: Func, blocks: &[BlockId]) -> bool {
        let body = &self.p.function(f).body;
        let mut local = vec![false; body.values().len()];
        for &b in blocks {
            for &v in body.ops(b) {
                local[v.index()] = true;
            }
        }
        self.check(f, blocks.iter().copied(), |v| local[v.index()])
    }

    fn check(
        &self,
        f: Func,
        mut blocks: impl Iterator<Item = BlockId>,
        local: impl Fn(Value) -> bool,
    ) -> bool {
        let body = &self.p.function(f).body;
        let frame = self.a.frame(f);
        blocks.all(|b| {
            frame.live(b)
                && !matches!(body.term(b), Term::Yield { .. })
                && body.ops(b).iter().all(|&v| {
                    if matches!(body.inst(v).unwind, Unwind::Handler(_))
                        || frame
                            .calls
                            .get(&v)
                            .is_some_and(|calls| calls.iter().any(|c| !self.function(c.callee)))
                    {
                        return false;
                    }
                    let args = body.args(v);
                    let op = body.op(v);
                    // Adapters, list constructors and other consumers can
                    // implicitly advance an input. Handle only explicit steps.
                    if op != Op::Iter
                        && op != Op::Advance
                        && args.iter().any(|&x| frame.fact(x).has(Kind::Iterator))
                    {
                        return false;
                    }
                    match op {
                        Op::Advance => self.private_step(f, body, args[0], &local),
                        Op::Import(_)
                        | Op::ImportChild(_)
                        | Op::ImportAll
                        | Op::Class(_)
                        | Op::Function(_)
                        | Op::Compare(Compare::Is | Compare::IsNot)
                        | Op::Format(_)
                        | Op::Unsupported(_)
                        | Op::Sent
                        | Op::Exception => false,
                        Op::Call | Op::CallNamed(_) => {
                            let Some(kinds) = frame.fact(args[0]).kinds.as_slice() else {
                                return false;
                            };
                            if kinds == [Kind::Member(Member::Append)]
                                && matches!(body.op(args[0]), Op::Get(_))
                            {
                                let object = body.args(args[0])[0];
                                return local(object) && body.op(object) == Op::ListBuilder;
                            }
                            !kinds.is_empty()
                                && kinds.iter().all(|&k| match k {
                                    Kind::Native(
                                        Builtin::Hash
                                        | Builtin::Id
                                        | Builtin::Next
                                        | Builtin::Repr
                                        | Builtin::Bytes
                                        | Builtin::Str
                                        | Builtin::Ascii,
                                    ) => false,
                                    Kind::Function(_) | Kind::Method(..) => frame
                                        .calls
                                        .get(&v)
                                        .is_some_and(|calls| calls.iter().any(|c| c.target == k)),
                                    Kind::Member(Member::Span(m)) => matches!(
                                        m.op,
                                        crate::SpanOp::StartsWith | crate::SpanOp::EndsWith
                                    ),
                                    Kind::Native(_) => true,
                                    _ => false,
                                })
                                && !self.a.barriers.contains(&Site::new(f, v))
                        }
                        _ => !self.a.barriers.contains(&Site::new(f, v)),
                    }
                })
        })
    }

    fn private_step(
        &self,
        f: Func,
        body: &Body,
        cursor: Value,
        local: &impl Fn(Value) -> bool,
    ) -> bool {
        if body.op(cursor) != Op::Iter || !local(cursor) {
            return false;
        }
        let src = body.args(cursor)[0];
        let frame = self.a.frame(f);
        if frame.fact(src).has(Kind::Iterator) {
            // iter(iterator) is the very same cursor. Only accept an
            // adapter constructed in this region from non-cursor lanes.
            local(src)
                && self.a.adapters.contains_key(&Site::new(f, src))
                && frame.fact(cursor).sites.only() == Some(Site::new(f, src))
        } else {
            frame.fact(cursor).sites.only() == Some(Site::new(f, cursor))
        }
    }
}
