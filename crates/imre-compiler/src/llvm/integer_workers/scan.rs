//! Keep an updated list element in a register while scanning a disjoint
//! interval of the same private list. All guards precede publication.
use super::{Binary, Builtin, CmpOp, Expr, ExprKind, Frame, Statement, Worker};

pub(super) struct Scan {
    cursor: usize,
    pivot: usize,
    predicate: &'static str,
    increment: i32,
}

fn item(frame: &Frame<'_>, expr: &Expr) -> Option<usize> {
    let ExprKind::Builtin(
        Builtin::ListGet(_)
        | Builtin::ListGetStable(_)
        | Builtin::ListGetI32(_)
        | Builtin::ListGetBounded { .. }
        | Builtin::ListGetBoundedInBounds { .. },
        args,
    ) = &expr.kind
    else {
        return None;
    };
    let [list, at] = args.as_slice() else {
        return None;
    };
    let ExprKind::Local(slot) = at.kind else {
        return None;
    };
    frame.is_list(list).then_some(slot)
}

impl Scan {
    pub(super) fn recognize(frame: &Frame<'_>, cursor: usize, body: &[Statement]) -> Option<Self> {
        let [Statement::If(test, yes, no)] = body else {
            return None;
        };
        let [Statement::AugmentItem(list, index, op, step)] = yes.as_slice() else {
            return None;
        };
        // Each accepted scan starts inside the immediate interval and
        // performs at most CAPACITY i32 increments. The disjointness and
        // size guards in scan() therefore prove the same result for
        // checked and wrapping addition, including intermediate values.
        if op.under_no_overflow() != Binary::Add {
            return None;
        }
        let ExprKind::Local(pivot) = index.kind else {
            return None;
        };
        let ExprKind::Compare(values, ops) = &test.kind else {
            return None;
        };
        let ([a, b], [op]) = (values.as_slice(), ops.as_slice()) else {
            return None;
        };
        if !no.is_empty() || !frame.is_list(list) || pivot == cursor {
            return None;
        }
        let (left, right) = (item(frame, a)?, item(frame, b)?);
        let reversed = if left == cursor && right == pivot {
            false
        } else if left == pivot && right == cursor {
            true
        } else {
            return None;
        };
        let predicate = match (op, reversed) {
            (CmpOp::Lt, false) | (CmpOp::Gt, true) => "slt",
            (CmpOp::LtE, false) | (CmpOp::GtE, true) => "sle",
            (CmpOp::Gt, false) | (CmpOp::Lt, true) => "sgt",
            (CmpOp::GtE, false) | (CmpOp::LtE, true) => "sge",
            (CmpOp::Eq, _) => "eq",
            (CmpOp::NotEq, _) => "ne",
            _ => return None,
        };
        Some(Self {
            cursor,
            pivot,
            predicate,
            increment: step.tagged_integer_literal()?.try_into().ok()?,
        })
    }
}

impl Worker {
    fn in_bounds(&mut self, at: &str) {
        let fits = self
            .ir
            .instruction(format!("icmp ult i64 {at}, {}", self.length));
        self.guard(&fits);
    }

    pub(super) fn scan(
        &mut self,
        frame: &Frame<'_>,
        scan: Scan,
        first: &str,
        stop: &str,
        step: i64,
    ) -> Option<()> {
        let [prepare, head, write, end] = std::array::from_fn(|_| self.ir.label());
        let cmp = if step == 1 { "slt" } else { "sgt" };
        let nonempty = self
            .ir
            .instruction(format!("icmp {cmp} i64 {first}, {stop}"));
        self.ir.branch(&nonempty, &prepare, &end);
        self.ir.start(&prepare);

        // A non-empty unit-stride range visits every index between the
        // endpoints. An overlapping pivot or negative index retries the
        // original loop, which also handles Python's negative indexing.
        let last = self.ir.instruction(format!("sub nsw i64 {stop}, {step}"));
        let (low, high) = if step == 1 {
            (first, last.as_str())
        } else {
            (last.as_str(), first)
        };
        let pivot = self.local(frame, scan.pivot)?;
        self.in_bounds(low);
        self.in_bounds(high);
        self.in_bounds(&pivot);
        let before = self.ir.instruction(format!("icmp ult i64 {pivot}, {low}"));
        let after = self.ir.instruction(format!("icmp ugt i64 {pivot}, {high}"));
        let disjoint = self.ir.instruction(format!("or i1 {before}, {after}"));
        self.guard(&disjoint);
        let distance = self.ir.instruction(format!("sub nuw i64 {high}, {low}"));
        let count = self.ir.instruction(format!("add nuw i64 {distance}, 1"));
        let fuel = self.load("%fuel");
        let enough = self.ir.instruction(format!("icmp ugt i64 {fuel}, {count}"));
        self.guard(&enough);
        let left = self.ir.instruction(format!("sub nuw i64 {fuel}, {count}"));
        self.store("%fuel", &left);

        let acc = self.scratch("i64");
        let target = frame.address(scan.cursor)?;
        let pos = self.ir.instruction(format!(
            "getelementptr inbounds i64, ptr %data, i64 {pivot}"
        ));
        let initial = self.load(&pos);
        self.store(&acc, &initial);
        self.store(&target, first);
        self.ir.jump(&head);
        self.ir.start(&head);
        let i = self.load(&target);
        let ptr = self
            .ir
            .instruction(format!("getelementptr inbounds i64, ptr %data, i64 {i}"));
        let item = self.load(&ptr);
        let current = self.load(&acc);
        let yes = self
            .ir
            .instruction(format!("icmp {} i64 {item}, {current}", scan.predicate));
        let delta = self
            .ir
            .instruction(format!("select i1 {yes}, i64 {}, i64 0", scan.increment));
        // At most CAPACITY i32 increments from a signed 63-bit input fit
        // i64. The accumulator is monotone, so only its final value needs
        // a signed 63-bit check.
        let next = self
            .ir
            .instruction(format!("add nsw i64 {current}, {delta}"));
        self.store(&acc, &next);
        let advance = self.ir.instruction(format!("add nsw i64 {i}, {step}"));
        self.store(&target, &advance);
        let more = self
            .ir
            .instruction(format!("icmp ne i64 {advance}, {stop}"));
        self.ir.branch(&more, &head, &write);
        self.ir.start(&write);
        self.guard_integer(&next);
        self.store(&pos, &next);
        self.store(&target, &last);
        self.ir.jump(&end);
        self.ir.start(&end);
        Some(())
    }
}
