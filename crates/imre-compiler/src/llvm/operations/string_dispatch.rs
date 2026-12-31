//! Dispatch runs of exact string tests by UTF-8 byte length.
//!
//! Only a local and a literal are read before each branch. Neither can
//! execute Python code, and the local owns the byte view until selection.
//! The first unrecognized test remains in the fallback with its effects.

use super::{Emitter, Expr, ExprKind, Statement, Type};
use ruff_python_ast::CmpOp;
use std::collections::BTreeMap;

fn alternative(expr: &Expr) -> Option<(usize, &str)> {
    let ExprKind::Compare(parts, ops) = &expr.kind else {
        return None;
    };
    let ([a, b], [CmpOp::Eq]) = (parts.as_slice(), ops.as_slice()) else {
        return None;
    };
    let (slot, text) = match (&a.kind, &b.kind) {
        (ExprKind::Local(slot), ExprKind::Str(text))
        | (ExprKind::Str(text), ExprKind::Local(slot)) => (*slot, text),
        _ => return None,
    };
    (a.ty == Type::Str && b.ty == Type::Str).then_some((slot, text))
}

impl Emitter<'_, '_> {
    pub(super) fn string_dispatch(&mut self, stmt: &Statement) -> bool {
        let Statement::If(first, _, _) = stmt else {
            return false;
        };
        let Some((slot, _)) = alternative(first) else {
            return false;
        };
        if self.locals[slot] != Type::Str || self.line_slots[slot] {
            return false;
        }
        let mut arms = Vec::new();
        let mut tail = std::slice::from_ref(stmt);
        while let [Statement::If(test, yes, no)] = tail
            && let Some((candidate, text)) = alternative(test)
            && candidate == slot
        {
            arms.push((text, yes.as_slice()));
            tail = no.as_slice();
        }
        if arms.len() < 4 {
            return false;
        }
        // Equal byte lengths must retain source order, including repeated
        // labels. Distinct lengths cannot compare equal even for Unicode.
        let mut buckets = BTreeMap::<usize, Vec<usize>>::new();
        for (i, (text, _)) in arms.iter().enumerate() {
            buckets.entry(text.len()).or_default().push(i);
        }
        let source = self.borrow_slot(slot);
        let (bytes, length) = self.string_bytes(&source.operand);
        let fallback = self.body.name("string_fallback");
        let done = self.body.name("string_end");
        let tests: Vec<_> = arms.iter().map(|_| self.body.name("string_case")).collect();
        let labels: Vec<_> = arms.iter().map(|_| self.label()).collect();
        self.line(format!("switch i64 {length}, label %{fallback} ["));
        for (size, bucket) in &buckets {
            self.line(format!("  i64 {size}, label %{}", tests[bucket[0]]));
        }
        self.body.end("]");

        for (size, bucket) in buckets {
            for (i, &index) in bucket.iter().enumerate() {
                self.start(&tests[index]);
                if size == 0 {
                    self.jump(&labels[index]);
                    continue;
                }
                let literal = self.frame_string(arms[index].0);
                let order = self.instruction(format!(
                    "call i32 @memcmp(ptr {bytes}, ptr @{literal}, i64 {size})"
                ));
                let equal = self.instruction(format!("icmp eq i32 {order}, 0"));
                let next = bucket.get(i + 1).map_or(&fallback, |&j| &tests[j]);
                self.branch(&equal, &labels[index], next);
            }
        }

        let mut reachable = false;
        for (label, suite) in labels
            .iter()
            .zip(arms.iter().map(|(_, suite)| *suite))
            .chain(std::iter::once((&fallback, tail)))
        {
            self.start(label);
            self.emit_block(suite);
            if !self.body.terminated {
                self.jump(&done);
                reachable = true;
            }
        }
        self.start(&done);
        if !reachable {
            self.body.end("unreachable");
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use crate::{CompileOptions, compile};

    #[test]
    fn length_selection_stops_at_the_first_nonliteral_test() {
        let source = include_str!("../../../../../tests/fixtures/primitives/string_dispatch.py");
        let llvm = compile(source, &CompileOptions::default()).unwrap();
        assert!(llvm.contains("label %string_fallback"));
        assert!(
            llvm.lines()
                .any(|line| line.contains("call i32 @memcmp(ptr") && line.contains(", ptr @str_"))
        );
        let shorter = source
            .replace("elif \"east\" == key:", "elif probe(key):")
            .replace("elif key == \"x\\0\":", "elif probe(key):");
        let ordinary = compile(&shorter, &CompileOptions::default()).unwrap();
        assert!(!ordinary.contains("label %string_fallback"));
    }
}
