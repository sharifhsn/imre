//! Batch pure integer reductions over a private character cursor.

use super::*;

/// A single definition by literal string repetition determines a period
/// for *every* rotation of the cursor. Rebinding the source, or creating a
/// different iterator in the same slot, invalidates this proof.
pub(super) fn periods(function: &Function) -> BTreeMap<usize, Box<str>> {
    fn literal(value: &Expr) -> Option<&str> {
        let ExprKind::Binary(Binary::Multiply, x, y, _) = &value.kind else {
            return None;
        };
        let pattern = match (&x.kind, &y.kind) {
            (ExprKind::Str(s), _) if y.ty == Type::Int => s,
            (_, ExprKind::Str(s)) if x.ty == Type::Int => s,
            _ => return None,
        };
        // Bound work and metadata per use. Longer units have the ordinary scan.
        (1..=4096)
            .contains(&pattern.len())
            .then_some(pattern.as_str())
    }

    let mut strings = BTreeMap::new();
    let mut seen = function.params.iter().copied().collect::<BTreeSet<_>>();
    ir::walk_writes(&function.body, |slot, value| {
        if function.locals[slot] != Type::Str {
            return;
        }
        if !seen.insert(slot) {
            strings.remove(&slot);
        } else if let Some(unit) = value.and_then(literal) {
            strings.insert(slot, Box::<str>::from(unit));
        }
    });
    let mut assigned = BTreeSet::new();
    let mut periods = BTreeMap::new();
    ir::walk_statements(&function.body, &mut |stmt| {
        if let Statement::Assign(
            slot,
            Expr {
                kind: ExprKind::Builtin(Builtin::StringIter, args),
                ..
            },
        ) = stmt
            && let [source] = args.as_slice()
        {
            if !assigned.insert(*slot) {
                periods.remove(slot);
                return;
            }
            let unit = if let ExprKind::Local(id) = source.kind {
                strings.get(&id).cloned()
            } else {
                literal(source).map(Box::<str>::from)
            };
            if let Some(unit) = unit {
                periods.insert(*slot, unit);
            }
        }
    });
    if !periods.is_empty() {
        // Do not disable the decoded scalar cache for unrelated consumers.
        let mut eligible = BTreeSet::new();
        ir::walk_statements(&function.body, &mut |stmt| {
            let found = match stmt {
                Statement::For { body, .. } => scan(body, true),
                Statement::While(_, body, _) => scan(body, false),
                _ => None,
            };
            if let Some(scan) = found {
                eligible.insert(scan.iterator);
            }
        });
        periods.retain(|slot, _| eligible.contains(slot));
    }
    periods
}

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

struct Scan {
    iterator: usize,
    sum: usize,
    op: Binary,
    needle: i64,
}

fn scan(body: &[Statement], indexed: bool) -> Option<Scan> {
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
        return None;
    };
    let (character, update) = match (indexed, rest) {
        (true, [update]) => (*key, update),
        // A direct character loop stops on exhaustion and publishes the
        // last successful pull in its visible target.
        (false, [Statement::If(test, yes, no), binding @ .., update])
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
                _ => return None,
            };
            if target == key {
                return None;
            }
            (*target, update)
        }
        _ => return None,
    };
    let (sum, op, needle) = reduction(update, character, *ready)?;
    if [character, *key].contains(&sum) {
        return None;
    }
    Some(Scan {
        iterator: *iterator,
        sum,
        op,
        needle,
    })
}

impl Emitter<'_, '_> {
    /// The ordinary body finishes each chunk, publishing the visible target
    /// and pull results before the next interrupt poll. Overlong bounds still
    /// fail at the original subscription with every preceding update applied.
    pub(super) fn advance_scalar_sum(&mut self, body: &[Statement], range: Option<[usize; 3]>) {
        let Some(Scan {
            iterator,
            sum,
            op,
            needle,
        }) = scan(body, range.is_some())
        else {
            return;
        };
        if self.locals[sum] != Type::Int
            || range.is_some_and(|slots| slots.contains(&sum))
            || !self.module.source_frames.is_empty()
        {
            return;
        }
        let Some(scan) = self.forward_cursors.get(&iterator).cloned() else {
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
        let word = if let Some(pattern) = scan.period {
            let (length, score) = pattern.chars().fold((0, 0_i64), |(count, total), ch| {
                let code = i64::from(ch as u32);
                let contribution = if needle < 0 {
                    code
                } else {
                    i64::from(code == needle)
                };
                (count + 1, total + contribution)
            });
            self.instruction(format!(
                "call i64 @imre_periodic_scalar_prefix(ptr {}, ptr {end}, ptr {at}, i64 {stop}, i64 {}, i64 {length}, i64 {score}, i32 {needle})",
                scan.next, pattern.len()
            ))
        } else {
            self.instruction(format!(
                "call i64 @imre_scalar_prefix(ptr {}, ptr {end}, ptr {decoded}, ptr {at}, i64 {stop}, i32 {needle})",
                scan.next
            ))
        };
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

#[cfg(test)]
mod tests {
    use crate::{CompileOptions, compile};

    #[test]
    fn periods_must_be_proven_for_every_definition() {
        for (init, rebind, fast) in [
            ("'éa' * n", "", true),
            ("n * 'ab'", "", true),
            ("n * ''", "", false),
            ("'λ' * n", "if n > 9:\n        text = 'q'\n    ", false),
            ("other * n", "", false),
        ] {
            let source = format!(
                "def score(n: int, other: str) -> int:\n    text = {init}\n    {rebind}total = 0\n    for ch in text:\n        total += ord(ch)\n    return total\n"
            );
            let code = compile(&source, &CompileOptions::default()).unwrap();
            assert_eq!(
                code.contains("call i64 @imre_periodic_scalar_prefix("),
                fast,
                "{source}"
            );
        }
    }
}
