//! Keep a private prepend accumulator in reverse order until its final read.

use super::Emitter;
use crate::ir::{self, Binary, Builtin, Expr, ExprKind, Function, Statement, Type};

pub(super) fn prefix(slot: usize, rhs: &Expr) -> Option<&Expr> {
    if let ExprKind::Binary(Binary::Add, left, right, ..) = &rhs.kind
        && left.ty == Type::Bytes
        && matches!(right.kind, ExprKind::Local(i) if i == slot)
    {
        Some(left)
    } else {
        None
    }
}

fn loop_updates(suite: &[Statement], slot: usize) -> usize {
    let mut count = 0;
    for stmt in suite {
        if let Statement::While(_, body, _) | Statement::For { body, .. } = stmt {
            ir::walk_statements(body, &mut |stmt| {
                if let Statement::Assign(to, rhs) = stmt
                    && *to == slot
                    && prefix(slot, rhs).is_some()
                {
                    count += 1;
                }
            });
        } else {
            stmt.suites(|body| count += loop_updates(body, slot));
        }
    }
    count
}

pub(super) fn select(f: &Function) -> Option<usize> {
    let (
        Statement::Return(Expr {
            ty: Type::Bytes,
            kind: ExprKind::Local(slot),
        }),
        body,
    ) = f.body.split_last()?
    else {
        return None;
    };
    let slot = *slot;
    let init = body
        .iter()
        .position(|s| matches!(s, Statement::Assign(to, _) if *to == slot))?;
    let updates = loop_updates(&body[init + 1..], slot);
    if updates == 0 {
        return None;
    }

    // Each update accounts for one read and one write. The initializer
    // dominates the updates, and the final return consumes the only other
    // read. Count ALL uses (including those in prefixes, handlers, expression
    // scopes and cleanup) so nothing can alias a reversed intermediate.
    let (reads, writes) = f.local_uses();
    (reads[slot] == updates + 1 && writes[slot] == updates + 1).then_some(slot)
}

impl Emitter<'_, '_> {
    pub(super) fn prepend_bytes(&mut self, slot: usize, prefix: &Expr) {
        let slot_args = format!("ptr %local{slot}, ptr %prepend_reversed");
        if let ExprKind::Builtin(Builtin::Bytes, args) = &prefix.kind
            && let [
                Expr {
                    kind: ExprKind::List(items),
                    ty: Type::ListInt,
                },
            ] = args.as_slice()
            && let [digit] = items.as_slice()
            && digit.ty == Type::Int
        {
            let digit = self.operand(digit);
            self.checked_status(format!(
                "call i32 @imre_bytes_prepend_int({slot_args}, i64 {})",
                digit.value.operand
            ));
            self.release_operand(&digit);
            return;
        }

        // Consume a contiguous slice directly. Evaluate every other prefix
        // normally (including strided slices and their step-zero check).
        let (source, bounds) = if let ExprKind::Builtin(Builtin::Slice, args) = &prefix.kind
            && let [source, start, stop, step] = args.as_slice()
            && source.ty == Type::Bytes
            && ir::omitted(step)
        {
            let source = self.operand(source);
            (source, Some((self.operand(start), self.operand(stop))))
        } else {
            (self.operand(prefix), None)
        };
        let (start, stop) = bounds.as_ref().map_or(("0", "0"), |(lo, hi)| {
            (lo.value.operand.as_str(), hi.value.operand.as_str())
        });
        self.checked_status(format!(
            "call i32 @imre_bytes_prepend_slice({slot_args}, ptr {}, i64 {start}, i64 {stop})",
            source.value.operand
        ));
        if let Some((lo, hi)) = bounds {
            self.release_operand(&hi);
            self.release_operand(&lo);
        }
        self.release_operand(&source);
    }
}

#[cfg(test)]
mod tests {
    use crate::{CompileOptions, compile};

    const SOURCE: &str = r#"
def encode(n: int, table: bytes) -> bytes:
    out = table
    while n > 0:
        n -= 1
        out = table[n:n+1] + out
    return out
"#;

    #[test]
    fn no_temporary_bytes_or_lists_in_private_prepend_loop() {
        for (prefix, suffix) in [("table[n:n+1]", "slice"), ("bytes([n])", "int")] {
            let source = SOURCE.replace("table[n:n+1]", prefix);
            let ir = compile(&source, &CompileOptions::default()).unwrap();
            assert!(ir.contains(&format!("call i32 @imre_bytes_prepend_{suffix}(")));
            assert_eq!(
                ir.matches("call void @imre_bytes_prepend_finish(").count(),
                1
            );
            for allocation in ["bytes_concat", "bytes_slice", "list_new"] {
                assert!(!ir.contains(&format!("call ptr @imre_{allocation}(")));
            }
        }
    }

    #[test]
    fn every_access_must_be_accounted_for() {
        for extra in ["out = table", "print(out)", "out = out[1:] + out"] {
            let source = SOURCE.replace("n -= 1", &format!("n -= 1\n        {extra}"));
            let ir = compile(&source, &CompileOptions::default()).unwrap();
            assert!(!ir.contains("call i32 @imre_bytes_prepend_"), "{extra}");
        }
        let plain = CompileOptions {
            plain_native: true,
            ..Default::default()
        };
        let ir = compile(SOURCE, &plain).unwrap();
        assert!(!ir.contains("call i32 @imre_bytes_prepend_"));
    }

    #[test]
    fn one_list_spread_is_not_one_byte() {
        let source = SOURCE
            .replace("n: int", "digits: list[int], n: int")
            .replace("table[n:n+1]", "bytes([*digits])");
        let ir = compile(&source, &CompileOptions::default()).unwrap();
        assert!(ir.contains("call ptr @imre_bytes_list("));
        assert!(!ir.contains("call i32 @imre_bytes_prepend_int("));
    }
}
