//! Lower decimal joins without materializing a sequence of formatted strings.
use super::{Builtin, Emitter, Expr, ExprKind, Operand, Type, Value, concat_leaves};
use crate::ir;

impl Emitter<'_, '_> {
    pub(super) fn join_ints(&mut self, args: &[Operand], sites: &ir::JoinOrigins) -> Value {
        let call = match args {
            [separator, list] => format!(
                "call ptr @imre_str_join_ints(ptr {}, ptr {})",
                separator.value.operand, list.value.operand
            ),
            [separator, start, stop, step] => format!(
                "call ptr @imre_str_join_int_range(ptr {}, i64 {}, i64 {}, i64 {})",
                separator.value.operand,
                start.value.operand,
                stop.value.operand,
                step.value.operand
            ),
            _ => unreachable!("checked integer join layout"),
        };
        let result = self.instruction(call);
        // For map, both failures belong to the join and share one cleanup.
        if sites.conversion.is_some() {
            self.at_join_item(sites, |e| e.check_integer_conversion(&result));
        }
        let failed = self.instruction(format!("icmp ule ptr {result}, inttoptr (i64 1 to ptr)"));
        self.check_failed(&failed);
        self.owned(Value {
            ty: Type::Str,
            operand: result,
            small_integer: false,
        })
    }

    pub(super) fn join_fixed_row(&mut self, args: &[Operand], sites: &ir::JoinOrigins) -> Value {
        let (separator, fields) = args.split_first().expect("checked row separator");
        let count = 2 * fields.len() - 1;
        let scratch = self.entry_alloca(format!("[{count} x {{ ptr, i64 }}]"));
        let mut owners = Vec::new();
        for (i, field) in fields.iter().enumerate() {
            self.check_interrupt();
            if i != 0 {
                let part = self.part_slot(&scratch, 2 * i - 1);
                self.store_string_part(&part, &separator.value.operand, "-1");
            }
            let part = self.part_slot(&scratch, 2 * i);
            let field = &field.value;
            if field.ty == Type::Int {
                owners.extend(self.at_join_item(sites, |e| {
                    e.write_integer_part(field, &Builtin::Str(None), &part)
                }));
            } else {
                self.store_string_part(&part, &field.operand, "-1");
            }
        }
        self.check_interrupt(); // Exhaustion is also an iterator pull.
        self.finish_concat(scratch, count, owners)
    }

    pub(super) fn append_decimal_row(&mut self, collector: &Expr, row: &Expr) -> bool {
        let parts = concat_leaves(self, row);
        let empty = Expr {
            ty: Type::Str,
            kind: ExprKind::Str(String::new()),
        };
        // Only literals can surround the join. Evaluating a suffix call before
        // reading the slice, for example, could change a bytearray's contents.
        let (prefix, tail) = match parts.as_slice() {
            [first, rest @ ..] if matches!(first.kind, ExprKind::Str(_)) => (*first, rest),
            rest => (&empty, rest),
        };
        let (body, suffix) = match tail {
            [rest @ .., last] if matches!(last.kind, ExprKind::Str(_)) => (rest, *last),
            rest => (rest, &empty),
        };
        let [join] = body else { return false };
        let ExprKind::Builtin(Builtin::JoinDecimalBytes, args) = &join.kind else {
            return false;
        };
        let [separator, source, start, stop] = args.as_slice() else {
            unreachable!()
        };
        let mutable = source.ty == Type::ByteArray;
        let operands = [collector, prefix, separator, source, start, stop, suffix]
            .map(|arg| self.operand(arg));
        let [collector, prefix, separator, source, start, stop, suffix] =
            operands.each_ref().map(|arg| &arg.value.operand);
        self.checked_status(format!(
            "call i32 @imre_join_buffer_append_decimal(ptr {collector}, ptr {prefix}, ptr {separator}, ptr {source}, i1 zeroext {mutable}, i64 {start}, i64 {stop}, ptr {suffix})"
        ));
        for arg in operands.iter().rev() {
            self.release_operand(arg);
        }
        true
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_suffix_that_can_mutate_the_source_must_run_after_the_row_is_rendered() {
        let source = |suffix: &str| {
            format!(
                "def mutate(data: bytearray) -> str:\n    data.append(255)\n    return ']'\n\n\
             def render(data: bytearray) -> str:\n    rows = []\n    \
             rows.append('[' + ','.join(str(b) for b in data[:8]) + {suffix})\n    \
             return '|'.join(rows)\n"
            )
        };
        let emits = |suffix| {
            crate::compile(&source(suffix), &crate::CompileOptions::default())
                .unwrap()
                .contains("call i32 @imre_join_buffer_append_decimal(")
        };
        assert!(emits("']'"));
        assert!(!emits("mutate(data)"));
    }
}
