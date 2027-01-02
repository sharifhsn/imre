//! Lexicographic comparisons subscribe to the common prefix. Widening
//! any inspected component reschedules the comparison before a branch
//! can be considered unreachable.
use super::Solver;
use crate::{Fact, Kind, Place};
use imre_ir::Compare;
use std::cmp::Ordering;

impl Solver<'_> {
    pub(super) fn tuple_compare(&mut self, op: Compare, x: &Fact, y: &Fact) -> Option<bool> {
        let (Kind::Tuple(m), Kind::Tuple(n)) = (x.kind()?, y.kind()?) else {
            return None;
        };
        if matches!(
            op,
            Compare::In | Compare::NotIn | Compare::Is | Compare::IsNot
        ) {
            return None;
        }
        for i in 0..m.min(n) {
            let lhs = self.each(x, |s| Place::Component(s, i));
            let rhs = self.each(y, |s| Place::Component(s, i));
            let order = if lhs.kind()?.integer() && rhs.kind()?.integer() {
                if lhs.interval.compare(Compare::Eq, rhs.interval) == Some(true) {
                    Ordering::Equal
                } else if lhs.interval.compare(Compare::Lt, rhs.interval) == Some(true) {
                    Ordering::Less
                } else if lhs.interval.compare(Compare::Gt, rhs.interval) == Some(true) {
                    Ordering::Greater
                } else {
                    return None;
                }
            } else {
                self.p.name(lhs.text?).cmp(self.p.name(rhs.text?))
            };
            if order != Ordering::Equal {
                return relation(order, op);
            }
        }
        relation(m.cmp(&n), op)
    }
}
pub(super) fn relation(value: Ordering, op: Compare) -> Option<bool> {
    Some(match op {
        Compare::Eq => value.is_eq(),
        Compare::Ne => value.is_ne(),
        Compare::Lt => value.is_lt(),
        Compare::Le => value.is_le(),
        Compare::Gt => value.is_gt(),
        Compare::Ge => value.is_ge(),
        _ => return None,
    })
}
