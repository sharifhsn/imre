//! Bounded traversals of a pinned integer list. Perform an initial sequence
//! of word-only updates or additions and resume the ordinary loop on the
//! first guard failure. No iteration changes a reference count.
use super::{Binary, Builtin, Emitter, Expr, ExprKind, Statement, Type, small};
use ruff_python_ast::CmpOp;

enum Source {
    Constant(i64),
    Local(usize),
    Field(usize, usize),
}

impl Source {
    fn value(&self, code: &mut Emitter<'_, '_>) -> String {
        match *self {
            Self::Local(i) => code.borrow_slot(i),
            Self::Constant(n) => small(n),
            Self::Field(owner, field) => {
                let record = code.borrow_slot(owner);
                let ptr = code.field_pointer(&record, field);
                code.field_value(&ptr, Type::Int)
            }
        }
        .operand
    }
}

struct Walk {
    list: usize,
    cursor: usize,
    limit: Source,
    input: Source,
    sum: Option<usize>,
    stride: u32,
    descending: bool,
    inclusive: bool,
}

impl Emitter<'_, '_> {
    fn walk_plan(&self, test: &Expr, body: &[Statement]) -> Option<Walk> {
        let [action, Statement::Assign(cursor, step)] = body else {
            return None;
        };
        let cursor = *cursor;
        let ExprKind::Compare(values, ops) = &test.kind else {
            return None;
        };
        let ([at, end], [op]) = (values.as_slice(), ops.as_slice()) else {
            return None;
        };
        let (descending, inclusive) = match op {
            CmpOp::Lt => (false, false),
            CmpOp::LtE => (false, true),
            CmpOp::Gt => (true, false),
            CmpOp::GtE => (true, true),
            _ => return None,
        };
        let integer = |expr: &Expr| match expr.kind {
            ExprKind::Local(i) if expr.ty == Type::Int && self.locals[i] == Type::Int => Some(i),
            _ => None,
        };
        if integer(at)? != cursor || end.ty != Type::Int {
            return None;
        }
        // The view length is bounded by isize::MAX / size_of::<Word>().
        // One extra u32 step or doubling a valid positive index therefore
        // still fits a tagged immediate, even on the exit edge.
        let stride = if let Some((i, true, back)) = Self::low_bit_operands(step) {
            if i != cursor || back != descending {
                return None;
            }
            0
        } else {
            let (i, change) = match &step.kind {
                ExprKind::Binary(Binary::Subtract, a, b, _) => {
                    (integer(a)?, -b.tagged_integer_literal()?)
                }
                _ => step.local_integer_offset()?,
            };
            if i != cursor || change == 0 || (change < 0) != descending {
                return None;
            }
            change.unsigned_abs().try_into().ok()?
        };
        let scalar = |expr: &Expr| {
            if let Some(n) = expr.tagged_integer_literal() {
                Some(Source::Constant(n))
            } else {
                integer(expr).filter(|&i| i != cursor).map(Source::Local)
            }
        };
        let limit = if let ExprKind::Field(root, field) = &end.kind
            && let ExprKind::Local(owner) = root.kind
            && matches!(root.ty, Type::Class(_))
            && root.ty == self.locals[owner]
        {
            // Neither a list[int] update nor a local addition can write
            // a record field. Field projections here have no Python getter.
            Source::Field(owner, *field)
        } else {
            scalar(end)?
        };
        let (list, input, sum) = match action {
            Statement::AugmentItem(list, index, Binary::Add, addend)
                if integer(index)? == cursor && addend.ty == Type::Int =>
            {
                (list, scalar(addend)?, None)
            }
            Statement::Assign(sum, value) if *sum != cursor => {
                let ExprKind::Binary(Binary::Add, a, b, _) = &value.kind else {
                    return None;
                };
                let item = if integer(a) == Some(*sum) {
                    b
                } else if integer(b) == Some(*sum) {
                    a
                } else {
                    return None;
                };
                let ExprKind::Builtin(
                    Builtin::ListGet(_)
                    | Builtin::ListGetStable(_)
                    | Builtin::ListGetI32(_)
                    | Builtin::ListGetBounded { .. }
                    | Builtin::ListGetBoundedInBounds { .. },
                    args,
                ) = &item.kind
                else {
                    return None;
                };
                let [list, index] = args.as_slice() else {
                    return None;
                };
                if integer(index)? != cursor || matches!(limit, Source::Local(i) if i == *sum) {
                    return None;
                }
                (list, Source::Local(*sum), Some(*sum))
            }
            _ => return None,
        };
        // Both an enclosing fixed region and a loop-local update view
        // guarantee stable storage until this loop returns.
        let ExprKind::Local(list) = list.kind else {
            return None;
        };
        if self.locals[list] != Type::ListInt || !self.int_buffers.contains_key(&list) {
            return None;
        }
        Some(Walk {
            list,
            cursor,
            limit,
            input,
            sum,
            stride,
            descending,
            inclusive,
        })
    }

    pub(super) fn indexed_prefix(&mut self, test: &Expr, body: &[Statement]) {
        let Some(plan) = self.walk_plan(test, body) else {
            return;
        };
        self.output
            .local_helper("int_buffer_prefix", include_str!("int_buffer_prefix.ll"));
        let (ptr, n) = self.int_buffers[&plan.list].clone();
        let index = self.borrow_slot(plan.cursor).operand;
        let limit = plan.limit.value(self);
        let operand = plan.input.value(self);
        let result = self.instruction(format!(
            "call {{i64, i64}} @int_buffer_prefix(ptr {ptr}, i64 {n}, i64 {index}, i64 {limit}, i64 {operand}, i64 {}, i1 {}, i1 {}, i1 {})",
            plan.stride, plan.descending, plan.inclusive, plan.sum.is_none()
        ));
        // If either local was a heap owner the helper returns it unchanged.
        // Otherwise both the original and replacement are immediate words.
        for (i, slot) in [Some(plan.cursor), plan.sum].into_iter().enumerate() {
            if let Some(slot) = slot {
                let next = self.instruction(format!("extractvalue {{i64, i64}} {result}, {i}"));
                self.line(format!("store i64 {next}, ptr %local{slot}"));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::{CompileOptions, compile};

    #[test]
    fn snapshot_only_invariant_integer_loop_inputs() {
        let source = include_str!("../../../../../tests/fixtures/primitives/indexed_walk.py");
        let llvm = compile(source, &CompileOptions::default()).unwrap();
        let prefix = "call {i64, i64} @int_buffer_prefix(";
        assert_eq!(llvm.matches(prefix).count(), 4);
        let plain = compile(
            source,
            &CompileOptions {
                plain_native: true,
                ..CompileOptions::default()
            },
        )
        .unwrap();
        assert!(!plain.contains(prefix));
    }
}
