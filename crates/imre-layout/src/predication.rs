//! Convert a conditional update to a scalar choice only after every
//! operation is known. A populated choice lets the machine execute the
//! update arm for both outcomes and select the prior word on a miss.
//! The semantic branch and its path facts remain available to analysis.
use crate::{Action, BodyPlan, Bounds, Layout, NumberPath, Plan, Ty};
use imre_analysis::{Frame, Site};
use imre_ir::{Binary, BlockId, Body, EdgeId, Func, Op, Term, Unwind, Value};
use std::collections::BTreeMap;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct StoreChoice {
    pub enter: EdgeId,
    pub test: Value,
    pub when_true: bool,
    pub previous: Value,
}

impl Plan<'_> {
    pub fn update_edge(&self, f: Func, edge: EdgeId) -> bool {
        if self.store_choices.is_empty() {
            return false;
        }
        let b = &self.program.function(f).body;
        b.ops(b.target(edge)).last().is_some_and(|&v| {
            self.store_choices
                .get(&Site::new(f, v))
                .is_some_and(|choice| choice.enter == edge)
        })
    }
}

pub(crate) fn select(p: &Plan<'_>) -> BTreeMap<Site, StoreChoice> {
    let mut choices = BTreeMap::new();
    for (i, frame) in p
        .analysis
        .frames
        .iter()
        .enumerate()
        .filter(|(_, fr)| fr.reachable())
    {
        let f = Func::at(i);
        let body = &p.program.function(f).body;
        let plan = p.body(f);
        if !plan
            .values
            .iter()
            .flatten()
            .any(|inst| matches!(inst.action, Action::SetIndex(Bounds::Forward)))
        {
            continue;
        }
        let mut preds = vec![0; body.blocks().len()];
        for e in body.edges() {
            preds[body.target(e).index()] += 1usize;
        }
        let proof = Proof {
            body,
            frame,
            plan,
            types: &p.types,
        };
        for b in body.blocks().filter(|&b| frame.live(b)) {
            let Term::Branch { condition, yes, no } = body.term(b) else {
                continue;
            };
            if !frame.taken(yes) || !frame.taken(no) || plan.ty(condition) != Ty::BOOL {
                continue;
            }
            for (enter, skip, when_true) in [(yes, no, true), (no, yes, false)] {
                if preds[body.target(enter).index()] != 1 {
                    continue;
                }
                if let Some((store, previous)) = proof.candidate(b, enter, skip) {
                    choices.insert(
                        Site::new(f, store),
                        StoreChoice {
                            enter,
                            test: condition,
                            when_true,
                            previous,
                        },
                    );
                    break;
                }
            }
        }
    }
    choices
}

struct Proof<'a> {
    body: &'a Body,
    frame: &'a Frame,
    plan: &'a BodyPlan,
    types: &'a crate::Types,
}

impl Proof<'_> {
    /// Equal result operands at the join are necessary but insufficient.
    /// No path-local refinement or coercion may become unconditional.
    fn outgoing(&self, enter: EdgeId, exit: EdgeId) -> Option<Vec<Value>> {
        let params = self.body.params(self.body.target(enter));
        let inputs = self.body.inputs(enter);
        let outgoing = self.body.inputs(exit);
        if params.len() > 16
            || outgoing.len() > 16
            || params.iter().zip(inputs).any(|(&v, &x)| {
                self.plan.ty(v) != self.plan.ty(x) || self.frame.fact(v) != self.frame.fact(x)
            })
        {
            return None;
        }
        Some(
            outgoing
                .iter()
                .map(|&v| params.iter().position(|&p| p == v).map_or(v, |i| inputs[i]))
                .collect(),
        )
    }

    fn candidate(&self, b: BlockId, enter: EdgeId, skip: EdgeId) -> Option<(Value, Value)> {
        let arm = self.body.target(enter);
        let bypass = self.body.target(skip);
        let (&store, work) = self.body.ops(arm).split_last()?;
        if work.len() > 8
            || !matches!(
                self.plan.inst(store).action,
                Action::SetIndex(Bounds::Forward)
            )
            || matches!(self.body.inst(store).unwind, Unwind::Handler(_))
        {
            return None;
        }
        let &[list, key, value] = self.body.args(store) else {
            return None;
        };
        if !matches!(
            self.types.get(self.plan.ty(list)),
            Layout::List(Ty::WORD, _)
        ) || self.plan.ty(value) != Ty::WORD
            || self.plan.ty(key) != Ty::WORD
        {
            return None;
        }
        let Term::Jump(exit) = self.body.term(arm) else {
            return None;
        };
        let join = self.body.target(exit);
        let taken = self.outgoing(enter, exit)?;
        if join == bypass {
            if taken != self.body.inputs(skip) {
                return None;
            }
        } else {
            if !self.body.ops(bypass).is_empty() {
                return None;
            }
            let Term::Jump(other) = self.body.term(bypass) else {
                return None;
            };
            if self.body.target(other) != join || self.outgoing(skip, other)? != taken {
                return None;
            }
        }
        let same_load = |v| {
            let args = self.body.args(v);
            matches!(self.plan.inst(v).action, Action::Index(Bounds::Forward))
                && self.plan.ty(v) == Ty::WORD
                && self.frame.origin(args[0]) == self.frame.origin(list)
                && self.frame.same_integer(args[1], key)
        };
        for &v in work {
            if matches!(self.body.inst(v).unwind, Unwind::Handler(_)) {
                return None;
            }
            if same_load(v) {
                continue;
            }
            let args = self.body.args(v);
            if !self.frame.discardable(self.body, v) {
                return None;
            }
            match self.body.op(v) {
                Op::ReadLocal(_) | Op::ReadName(_) if self.plan.ty(v) == self.plan.ty(args[0]) => {}
                Op::Int(_) if self.plan.ty(v) == Ty::WORD => (),
                Op::Binary(_) | Op::Augment(_)
                    if matches!(
                        self.plan.inst(v).action,
                        Action::Binary(
                            Binary::Add
                                | Binary::Sub
                                | Binary::Mul
                                | Binary::And
                                | Binary::Or
                                | Binary::Xor,
                            NumberPath::Word
                        )
                    ) && self.plan.ty(v) == Ty::WORD
                        && args.iter().all(|&x| self.plan.ty(x).small()) => {}
                _ => return None,
            }
        }
        // Require a read at the identical address in the common prefix.
        // A callback or mutation between that read and the branch kills
        // availability. Do not speculate a new load on a previously cold path.
        for &v in self.body.ops(b).iter().rev().take(12) {
            if same_load(v) {
                return Some((store, v));
            }
            if !self.frame.discardable(self.body, v) {
                break;
            }
        }
        None
    }
}
