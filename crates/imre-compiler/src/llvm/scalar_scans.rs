//! Batch pure integer reductions over a private character cursor.

use super::*;

fn reduction(statement: &Statement, key: usize, ready: usize) -> Option<(usize, Binary, i64)> {
    // The prefix covers only successful pulls. A checked read's exhaustion
    // branch is unreachable, but its success path must be a bare local.
    let scalar = |mut expr: &Expr| {
        if let ExprKind::Scope { body, value, clear } = &expr.kind
            && let [Statement::If(test, yes, _)] = body.as_slice()
            && matches!(test.kind, ExprKind::Local(slot) if slot == ready)
            && yes.is_empty()
            && clear.is_empty()
        {
            expr = value;
        }
        matches!(expr.kind, ExprKind::Local(slot) if slot == key)
    };
    let (update, needle) = match statement {
        Statement::If(test, yes, no) if no.is_empty() => {
            let ExprKind::Compare(values, ops) = &test.kind else {
                return None;
            };
            let ([lhs, rhs], [CmpOp::Eq], [update]) =
                (values.as_slice(), ops.as_slice(), yes.as_slice())
            else {
                return None;
            };
            let constant = if scalar(lhs) {
                rhs
            } else if scalar(rhs) {
                lhs
            } else {
                return None;
            };
            let needle = constant.tagged_integer_literal()?;
            if !(0..=0x10ffff).contains(&needle) {
                return None;
            }
            (update, needle)
        }
        _ => (statement, -1),
    };
    let Statement::Assign(sum, update) = update else {
        return None;
    };
    let ExprKind::Binary(op @ (Binary::Add | Binary::Subtract), lhs, rhs, ..) = &update.kind else {
        return None;
    };
    let acc = |e: &Expr| matches!(e.kind, ExprKind::Local(slot) if slot == *sum);
    let term = if acc(lhs) {
        rhs
    } else if *op == Binary::Add && acc(rhs) {
        lhs
    } else {
        return None;
    };
    let valid = if needle < 0 {
        scalar(term)
    } else {
        term.tagged_integer_literal() == Some(1)
    };
    valid.then_some((*sum, *op, needle))
}

impl Emitter<'_, '_> {
    /// The ordinary body finishes each chunk, publishing the visible target
    /// and pull results before the next interrupt poll. Overlong bounds still
    /// fail at the original subscription with every preceding update applied.
    pub(super) fn advance_scalar_sum(&mut self, body: &[Statement], range: Option<[usize; 3]>) {
        let [
            Statement::IterNext {
                kind: ir::IterNextKind::CodePoint,
                iterator,
                key,
                ready,
                value: None,
            },
            rest @ ..,
        ] = body
        else {
            return;
        };
        let (character, update) = match (range, rest) {
            (Some(_), [update]) => (*key, update),
            // A direct character loop stops on exhaustion and publishes the
            // last successful pull in its visible target.
            (None, [Statement::If(test, yes, no), binding @ .., update])
                if matches!(test.kind, ExprKind::Local(slot) if slot == *ready)
                    && yes.is_empty()
                    && matches!(no.as_slice(), [Statement::Exhaust]) =>
            {
                let target = match binding {
                    [Statement::Move(target, src)] if src == key => target,
                    [Statement::Assign(target, value), Statement::Clear(src)]
                        if src == key && matches!(value.kind, ExprKind::Local(s) if s == *key) =>
                    {
                        target
                    }
                    _ => return,
                };
                if target == key {
                    return;
                }
                (*target, update)
            }
            _ => return,
        };
        let Some((sum, op, needle)) = reduction(update, character, *ready) else {
            return;
        };
        if self.locals[sum] != Type::Int
            || [character, *key].contains(&sum)
            || range.is_some_and(|slots| slots.contains(&sum))
            || !self.module.source_frames.is_empty()
        {
            return;
        }
        let Some(scan) = self.forward_cursors.get(iterator).cloned() else {
            return;
        };
        let decoded = match scan.scalars {
            Some(cache) => self.instruction(format!("load ptr, ptr {}", cache.first)),
            None => "null".to_owned(),
        };
        let (at, stop) = match range {
            Some([_, cursor, stop]) => (format!("%local{cursor}"), self.borrow_slot(stop).operand),
            None => ("null".to_owned(), "1".to_owned()),
        };
        let end = self.instruction(format!("load ptr, ptr {}", scan.end));
        let word = self.instruction(format!(
            "call i64 @imre_scalar_prefix(ptr {}, ptr {end}, ptr {decoded}, ptr {at}, i64 {stop}, i32 {needle})",
            scan.next
        ));
        let changed = self.instruction(format!("icmp ne i64 {word}, 1"));
        self.when(&changed, |emitter| {
            let old = emitter.borrow_slot(sum);
            let delta = Value {
                ty: Type::Int,
                operand: word,
                small_integer: true,
            };
            let updated = emitter.binary(op, &old, &delta);
            emitter.store(sum, &updated);
        });
    }
}
