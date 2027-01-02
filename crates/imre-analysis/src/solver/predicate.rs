//! Recover a class predicate from its resolved callable target. A predicate
//! can outlive its source spelling. Only the exact SSA input survives through
//! the check, never a later load from the same field or mutable global.
use super::{Fact, Kind, Obs, Place, Solver};
use crate::Hierarchy;
use imre_ir::{Body, Builtin, Compare, Op, Program, Unary, Value, native::Handle};

enum Test {
    Exact(Kind),
    Check { subclass: bool, targets: Vec<Kind> },
}

impl Test {
    /// Return only a statically identified class. A tuple of different
    /// targets or a dynamic class token supplies no single layout proof.
    fn instance_target(&self) -> Option<imre_ir::Class> {
        let k = match self {
            Self::Exact(k) => *k,
            Self::Check {
                subclass: false,
                targets,
            } if targets.len() == 1 => targets[0],
            _ => return None,
        };
        if let Kind::Class(c) = k {
            Some(c)
        } else {
            None
        }
    }

    fn evaluate(&self, h: &Hierarchy, k: Kind) -> Option<bool> {
        match self {
            Self::Exact(target) => {
                let class = k.python_type()?;
                if matches!(class, Kind::SyntaxType(_) | Kind::ExceptionType)
                    || matches!(target, Kind::SyntaxType(_) | Kind::ExceptionType)
                {
                    return None;
                }
                Some(class == *target)
            }
            Self::Check { subclass, targets } => {
                for &expected in targets {
                    if h.check(k, expected, *subclass).value()? {
                        return Some(true);
                    }
                }
                Some(false)
            }
        }
    }
}

pub(super) struct Guard {
    subject: Value,
    test: Test,
    truth: bool,
}

fn local(body: &Body, mut v: Value) -> Value {
    while let Op::ReadLocal(_) = body.op(v) {
        v = body.args(v)[0];
    }
    v
}

impl Guard {
    pub(super) fn refine(
        &self,
        p: &Program,
        h: &Hierarchy,
        body: &Body,
        input: Value,
        fact: &mut Fact,
    ) {
        if local(body, input) != self.subject {
            return;
        }
        fact.kinds = fact
            .kinds
            .filtered(|k| self.test.evaluate(h, k).is_none_or(|b| b == self.truth));
        if fact.bottom() {
            *fact = Fact::default()
        } else if self.truth
            && let Some(c) = self.test.instance_target()
            && let Some(k) = p.syntax_kind(c)
            && let Some(handle) = p.syntax_node(k)
            && let Some(kinds) = fact.kinds.as_slice()
            && kinds.iter().all(|kind| matches!(kind, Kind::Handle(_)))
        {
            // A family is one semantic alternative even though its row
            // tag may vary. Intersection with a descendant refines the
            // tag while preserving the original owner and aliases.
            let mut result = crate::Choices::Empty;
            for &kind in kinds {
                let refined = match kind {
                    Kind::Handle(Handle::Family(base)) if let Some(b) = p.syntax_kind(base) => {
                        // Parser rows have one closed ancestry. A broad family
                        // can narrow, a contained family can flow unchanged,
                        // and a disjoint sibling cannot reach the true edge.
                        if k.is_a(b) {
                            Kind::Handle(handle)
                        } else if b.is_a(k) {
                            kind
                        } else {
                            continue;
                        }
                    }
                    _ => kind,
                };
                result.join(&crate::Choices::One(refined));
            }
            fact.kinds = result;
        }
    }
}

impl Solver<'_> {
    fn class_info(&mut self, info: &Fact, subclass: bool) -> Option<Test> {
        // The tuple is evaluated first. The checks themselves short-circuit
        // in order. Stop speculation at a join with ambiguous slots, a
        // recursive root or an excessively large tree of repeated tuples.
        let mut targets = vec![];
        let mut pending = vec![info.clone()];
        let mut remaining = 256u32;
        while let Some(value) = pending.pop() {
            match value.kind()? {
                Kind::Tuple(n) => {
                    remaining = remaining.checked_sub(n)?;
                    for i in (0..n).rev() {
                        pending.push(self.each(&value, |s| Place::Component(s, i)));
                    }
                }
                other => targets.push(other),
            }
        }
        Some(Test::Check { subclass, targets })
    }

    pub(super) fn check_class(&mut self, subject: &Fact, info: &Fact, subclass: bool) -> Fact {
        let mut result = None;
        if let Some(test) = self.class_info(info, subclass)
            && let Some(kinds) = subject.kinds.as_slice()
        {
            let mut mixed = false;
            for &k in kinds {
                let Some(value) = test.evaluate(&self.out.hierarchy, k) else {
                    self.effect(Obs::Raise);
                    return Fact::boolean(None);
                };
                mixed |= result.is_some_and(|r| r != value);
                result = Some(value);
            }
            if mixed {
                result = None;
            }
        } else {
            self.effect(Obs::Raise);
        }
        Fact::boolean(result)
    }

    pub(super) fn class_guard(
        &mut self,
        body: &Body,
        mut v: Value,
        mut truth: bool,
    ) -> Option<Guard> {
        loop {
            v = local(body, v);
            match body.op(v) {
                Op::Unary(Unary::Not) => truth = !truth,
                Op::Truth => (),
                _ => break,
            }
            v = body.args(v)[0];
        }
        if body.op(v) == Op::Call {
            let &[callee, subject, target] = body.args(v) else {
                return None;
            };
            let Kind::Native(b @ (Builtin::IsInstance | Builtin::IsSubclass)) =
                self.operand(callee).kind()?
            else {
                return None;
            };
            let info = self.operand(target);
            return Some(Guard {
                subject: local(body, subject),
                test: self.class_info(&info, b == Builtin::IsSubclass)?,
                truth,
            });
        }
        let Op::Compare(op @ (Compare::Is | Compare::IsNot)) = body.op(v) else {
            return None;
        };
        let args = body.args(v);
        for (source, target) in [(args[0], args[1]), (args[1], args[0])] {
            let call = local(body, source);
            if body.op(call) == Op::Call
                && let &[callee, subject] = body.args(call)
                && self.operand(callee).kind() == Some(Kind::Native(Builtin::Type))
                && let Some(class) = self.operand(target).kind()
                && class.is_class()
            {
                return Some(Guard {
                    subject: local(body, subject),
                    test: Test::Exact(class),
                    truth: truth == (op == Compare::Is),
                });
            }
        }
        None
    }
}
