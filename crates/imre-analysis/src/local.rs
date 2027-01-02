//! Effects of a call whose record arguments are all distinct and private.
//! This query uses the same receiver aliases as the readiness analysis.
//! A nullable parameter is admissible only when this particular invocation
//! supplies a concrete record. A merged receiver must still be a must-alias.
use crate::{Analysis, Frame, Kind, Place, Resolution};
use imre_ir::{Binary, Body, Builtin, Class, Func, Op, Program, Term, Unwind, Value};

#[derive(Clone, Copy, Debug)]
pub struct LocalEffects {
    /// A single fallible stage may be interleaved with total, private
    /// work. Two fallible stages could reorder the observed exception.
    pub may_raise: bool,
    /// Every normal exit returns the first argument itself.
    pub returns_first: bool,
}

impl Analysis {
    pub fn local_fields(
        &self,
        p: &Program,
        f: Func,
        c: Class,
        records: usize,
    ) -> Option<LocalEffects> {
        let def = p.function(f);
        let body = &def.body;
        let frame = self.frame(f);
        let params = body.params(Body::ENTRY);
        if !frame.reachable()
            || records == 0
            || records > params.len()
            || !def.captures.is_empty()
            || !acyclic(body)
            || ["__getattribute__", "__getattr__", "__setattr__", "__del__"]
                .iter()
                .any(|n| self.special(p, c, n) != Resolution::Absent)
        {
            return None;
        }
        if !params[records..].iter().all(|&v| number(frame, v)) {
            return None;
        }
        let mut aliases = vec![];
        for &v in &params[..records] {
            if frame.fact(v).without(Kind::None).kind() != Some(Kind::Record(c)) {
                return None;
            }
            aliases.push(crate::presence::receiver_copies(self, body, frame, v));
        }
        let mut result = LocalEffects {
            may_raise: false,
            returns_first: true,
        };
        for block in body.blocks() {
            if !frame.live(block) {
                return None;
            }
            match body.term(block) {
                Term::Return(x) => result.returns_first &= aliases[0][x.index()],
                Term::Jump(_) | Term::Branch { .. } => (),
                _ => return None,
            }
            for &v in body.ops(block) {
                if matches!(body.inst(v).unwind, Unwind::Handler(_)) {
                    return None;
                }
                if frame.discardable(body, v) {
                    continue;
                }
                let args = body.args(v);
                match body.op(v) {
                    Op::LoadGlobal(n)
                        if args.is_empty()
                            && self.initialized.contains(&Place::Global(def.file, n))
                            && matches!(frame.fact(v).kind(), Some(Kind::Native(_))) => {}
                    Op::Set(n) | Op::Get(n) => {
                        let field = Place::Field(c, n);
                        if !aliases.iter().any(|copy| copy[args[0].index()])
                            || !self.initialized.contains(&field)
                            || self.special(p, c, p.name(n)) != Resolution::Absent
                            || !self.slot(field).kind().is_some_and(Kind::numeric)
                            || args.get(1).is_some_and(|&x| !number(frame, x))
                        {
                            return None;
                        }
                    }
                    Op::Call
                        if args.len() == 2
                            && number(frame, args[1])
                            && matches!(
                                frame.fact(args[0]).kind(),
                                Some(Kind::Native(Builtin::Math(
                                    imre_ir::native::Math::Sin
                                        | imre_ir::native::Math::Cos
                                        | imre_ir::native::Math::Sqrt
                                )))
                            ) =>
                    {
                        result.may_raise = true;
                    }
                    Op::Binary(Binary::TrueDiv | Binary::FloorDiv | Binary::Rem)
                    | Op::Augment(Binary::TrueDiv | Binary::FloorDiv | Binary::Rem)
                        if args.iter().all(|&x| number(frame, x)) =>
                    {
                        result.may_raise = true;
                    }
                    _ => return None,
                }
            }
        }
        Some(result)
    }
}

fn number(frame: &Frame, v: Value) -> bool {
    frame.fact(v).kind().is_some_and(Kind::numeric)
}

/// A private call can still diverge. Require a topological order that
/// includes every block, even when one edge looks dead in this solve.
fn acyclic(body: &Body) -> bool {
    let mut counts = vec![0usize; body.blocks().len()];
    for edge in body.edges() {
        counts[body.target(edge).index()] += 1;
    }
    let mut stack = body
        .blocks()
        .filter(|b| counts[b.index()] == 0)
        .collect::<Vec<_>>();
    let mut visited = 0;
    while let Some(block) = stack.pop() {
        visited += 1;
        for edge in body.outgoing(block) {
            let target = body.target(edge);
            counts[target.index()] -= 1;
            if counts[target.index()] == 0 {
                stack.push(target);
            }
        }
    }
    visited == counts.len()
}
