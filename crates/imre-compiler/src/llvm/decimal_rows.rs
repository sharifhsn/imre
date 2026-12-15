//! Render a decimal join into a private collector without materializing the row.
use super::{Builtin, Emitter, Expr, ExprKind, Type, concat_leaves};

impl Emitter<'_, '_> {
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
