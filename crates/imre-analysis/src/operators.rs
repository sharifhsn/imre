//! Ordered Python operator resolution. Resolve class slots once, without
//! running descriptors or guessing from a method's return annotation.
//! Every candidate remains an ordinary call. Revalidate the order when
//! the new calls and their effects have reached a fixed point.
use crate::{Analysis, Fact, Kind, Place, Resolution};
use imre_ir::{Class, Compare, Operator, OperatorArm, OperatorOrder, Program, Protocol};

impl Analysis {
    // A missing method and an unstable definition are different. Only the
    // former is evidence that a lower-priority slot may be tried first.
    fn slot_for(&self, p: &Program, c: Option<Class>, hook: Protocol) -> Option<Option<Place>> {
        let Some(c) = c else { return Some(None) };
        if self.hierarchy.order(c).is_empty() {
            return None;
        }
        match self.protocol(p, c, hook) {
            Resolution::Absent => Some(None),
            Resolution::Fixed(key) => Some(Some(key)),
            Resolution::Guarded => None,
        }
    }

    /// None on either side denotes a native operand. Native/native pairs
    /// always retain their existing lowering. A reflected number method
    /// can supersede the forward slot only when a strict subclass actually
    /// changes that method. Rich comparisons prioritize the subclass even
    /// for an inherited method, and may try both instances of one class.
    pub fn operator_order(
        &self,
        p: &Program,
        op: Operator,
        left: Option<Class>,
        right: Option<Class>,
    ) -> Option<OperatorOrder> {
        use OperatorArm::*;
        if left.is_none() && right.is_none() {
            return None;
        }
        let compare = matches!(op, Operator::Compare(_));
        let subclass = matches!((left,right),(Some(l),Some(r)) if l!=r && self.hierarchy.order(r).contains(&l));
        let inplace = match op {
            Operator::Augment(b) => self.slot_for(p, left, Protocol::InPlace(b))?.is_some(),
            _ => false,
        };
        let a = self.slot_for(p, left, op.hook(false))?;
        let b = if compare || left != right {
            self.slot_for(p, right, op.hook(true))?
        } else {
            None
        };
        let mut first = a.map(|_| Left);
        let mut second = b.map(|_| Right);
        if op == Operator::Compare(Compare::Ne) {
            if first.is_none()
                && self
                    .slot_for(p, left, Protocol::Rich(Compare::Eq))?
                    .is_some()
            {
                first = Some(NegateLeft);
            }
            if second.is_none()
                && self
                    .slot_for(p, right, Protocol::Rich(Compare::Eq))?
                    .is_some()
            {
                second = Some(NegateRight);
            }
        }
        if !inplace && first.is_none() && second.is_none() {
            return None;
        }
        let reverse_first = if !subclass || second.is_none() {
            false
        } else if compare {
            true
        } else {
            match (self.slot_for(p, left, op.hook(true))?, b) {
                (None, Some(_)) => true,
                (Some(old), Some(new)) if old != new => {
                    // Assigning the inherited function under the same
                    // name is not an override. Compare the actual binding.
                    let (Kind::Function(f), Kind::Function(g)) =
                        (self.slot(old).kind()?, self.slot(new).kind()?)
                    else {
                        return None;
                    };
                    if f == g && !p.function(f).captures.is_empty() {
                        return None;
                    }
                    f != g
                }
                _ => false,
            }
        };
        if reverse_first || first.is_none() {
            std::mem::swap(&mut first, &mut second)
        }
        Some(OperatorOrder {
            op,
            inplace,
            first,
            second,
        })
    }

    /// Formatting str and bytes slots run before the right operand's
    /// reflected hook, even when that operand is a user-defined record.
    pub fn accepts_operator_left(&self, op: Operator, left: &Fact) -> bool {
        !matches!(
            op,
            Operator::Binary(imre_ir::Binary::Rem) | Operator::Augment(imre_ir::Binary::Rem)
        ) || !(left.has(Kind::Str) || left.has(Kind::Bytes))
    }

    pub fn valid_operator_order(
        &self,
        p: &Program,
        order: OperatorOrder,
        left: &Fact,
        right: &Fact,
    ) -> bool {
        let (Some(x), Some(y)) = (left.kinds.as_slice(), right.kinds.as_slice()) else {
            return false;
        };
        let class = |k| {
            if let Kind::Record(c) = k {
                Some(c)
            } else {
                None
            }
        };
        self.accepts_operator_left(order.op, left)
            && !x.is_empty()
            && !y.is_empty()
            && x.iter().all(|&l| {
                y.iter()
                    .all(|&r| self.operator_order(p, order.op, class(l), class(r)) == Some(order))
            })
    }
}
