//! Reuse a private UTF-8 cursor for scalar reads in a forward index loop.

use std::collections::{BTreeMap, BTreeSet};

use super::{Builtin, Expr, ExprKind, Function, IterNextKind, Statement, Type, ir, one_character};

fn source(value: &Expr, target: usize) -> Option<usize> {
    let ExprKind::Builtin(Builtin::StringGet, args) = &value.kind else {
        return None;
    };
    let [text, index] = args.as_slice() else {
        return None;
    };
    let ExprKind::Local(slot) = text.kind else {
        return None;
    };
    (text.ty == Type::Str && matches!(index.kind, ExprKind::Local(i) if i == target))
        .then_some(slot)
}

/// Only ord and comparisons among exact one-character strings can consume a
/// code point directly. Escaping strings keep their ordinary representation.
fn scalar_operands(
    value: &Expr,
    target: usize,
    eligible: impl Fn(usize) -> bool,
) -> Option<&[Expr]> {
    let operands = match &value.kind {
        ExprKind::Builtin(Builtin::Ord, args) => args,
        ExprKind::Compare(values, ops) if !ir::Compare::has_identity_or_membership(ops) => values,
        _ => return None,
    };
    // Check the entire chain before changing any operand's representation.
    let mut indexed = false;
    for item in operands {
        if one_character(item).is_none() {
            if !eligible(source(item, target)?) {
                return None;
            }
            indexed = true;
        }
    }
    indexed.then_some(operands)
}

fn length_of(bound: &Expr) -> Option<usize> {
    if let ExprKind::Builtin(Builtin::Len, args) = &bound.kind
        && let [
            Expr {
                ty: Type::Str,
                kind: ExprKind::Local(slot),
            },
        ] = args.as_slice()
    {
        Some(*slot)
    } else {
        None
    }
}

/// Cursor setup can run even for an empty range or an unreachable read.
/// Only hoist a source that the range already reads, or one rooted by a
/// parameter or dominating assignment with no intervening clears or moves.
pub(super) fn specialize(function: &mut Function) {
    let mut rooted = vec![false; function.locals.len()];
    for &param in &function.params {
        rooted[param] = true;
    }
    for stmt in &mut function.body {
        let body = std::slice::from_mut(stmt);
        ir::walk_writes(body, |slot, value| {
            if value.is_none() {
                rooted[slot] = false;
            }
        });
        ir::rewrite_statements(body, &mut |stmt| {
            specialize_loop(stmt, &mut function.locals, &rooted);
        });
        if let Statement::Assign(slot, _) = stmt {
            rooted[*slot] = true;
        }
    }
}

/// Keep the original range, including its visible target, break, continue and else.
fn specialize_loop(statement: &mut Statement, locals: &mut Vec<Type>, rooted: &[bool]) {
    let Statement::For {
        target, args, body, ..
    } = statement
    else {
        return;
    };
    let bound = match args.as_slice() {
        [bound] => bound,
        [start, bound] if start.tagged_integer_literal() == Some(0) => bound,
        [start, bound, step]
            if start.tagged_integer_literal() == Some(0)
                && step.tagged_integer_literal() == Some(1) =>
        {
            bound
        }
        _ => return,
    };
    let exact = length_of(bound);
    // Cursor setup precedes evaluation of the range. Exclude bound expressions
    // that could rebind the string or establish a new local.
    if exact.is_none() && !matches!(bound.kind, ExprKind::Local(_) | ExprKind::Int(_)) {
        return;
    }
    let target = *target;
    let mut written = BTreeSet::new();
    ir::walk_writes(body, |slot, _| {
        written.insert(slot);
    });
    if written.contains(&target) {
        return;
    }
    let mut sources = BTreeMap::new();
    ir::walk_expressions(body, &mut |value| {
        let stable = |text: usize| {
            locals[text] == Type::Str
                && (exact == Some(text) || rooted[text])
                && !written.contains(&text)
        };
        if let Some(items) = scalar_operands(value, target, stable) {
            for text in items.iter().filter_map(|item| source(item, target)) {
                sources.insert(text, 0);
            }
        }
    });

    if sources.is_empty() {
        return;
    }
    let mut setup = Vec::new();
    let mut advance = Vec::new();
    let mut clear = Vec::new();
    for (&text, slot) in &mut sources {
        let iterator = locals.len();
        *slot = iterator;
        let code = iterator + 1;
        let ready = iterator + 2;
        locals.extend([Type::Iterator, Type::Int, Type::Bool]);
        clear.extend([iterator, code, ready]);
        advance.push(Statement::IterNext {
            kind: IterNextKind::CodePoint,
            iterator,
            key: code,
            value: None,
            ready,
        });
        setup.push(Statement::Assign(
            iterator,
            Expr {
                ty: Type::Iterator,
                kind: ExprKind::Builtin(Builtin::StringIter, vec![Expr::local(text, Type::Str)]),
            },
        ));
    }
    ir::walk_expressions_mut(body, &mut |value| {
        if scalar_operands(value, target, |text| sources.contains_key(&text)).is_none() {
            return;
        }
        let read = |get: Expr| {
            let text = source(&get, target).expect("checked indexed operand");
            let iterator = sources[&text];
            let code = iterator + 1;
            let ready = iterator + 2;
            let scalar = Expr::local(code, Type::Int);
            if exact == Some(text) {
                return scalar;
            }
            // A longer range may skip the read or break first. On exhaustion
            // perform the original checked subscription at its evaluation site.
            Expr {
                ty: Type::Int,
                kind: ExprKind::Scope {
                    body: vec![Statement::If(
                        Expr::local(ready, Type::Bool),
                        vec![],
                        vec![Statement::Expr(get)],
                    )],
                    value: Box::new(scalar),
                    clear: vec![],
                },
            }
        };
        match &mut value.kind {
            ExprKind::Builtin(Builtin::Ord, args) => *value = read(args.pop().unwrap()),
            ExprKind::Compare(values, _) => {
                for item in values {
                    *item = match one_character(item) {
                        Some(ch) => Expr::integer(ch),
                        None => read(item.clone()),
                    };
                }
            }
            _ => unreachable!(),
        }
    });
    body.splice(0..0, advance);
    setup.push(std::mem::replace(statement, Statement::Clear(clear[0])));
    *statement = Statement::Scope { body: setup, clear };
}

#[cfg(test)]
mod tests {
    use crate::{CompileOptions, compile};

    #[test]
    fn scalar_reads_share_a_cursor_and_only_unproved_bounds_need_checked_reads() {
        for (bound, body, checked) in [
            ("len(text)", "score += ord(text[i])", false),
            ("limit", "score += ord(text[i])", true),
            ("len(text)", "score += int('é' == text[i])", false),
            ("limit", "ch = text[i]\n        score += ord(ch)", true),
        ] {
            let source = format!(
                "def scan(text: str, limit: int) -> int:\n    score = 0\n    for i in range({bound}):\n        {body}\n    return score\n"
            );
            let llvm = compile(&source, &CompileOptions::default()).unwrap();
            assert!(llvm.contains("call i64 @next_utf8_value("), "{source}");
            assert_eq!(
                llvm.contains("call ptr @imre_str_get("),
                checked,
                "{source}"
            );
            assert!(!llvm.contains("call i64 @imre_ord("), "{source}");
        }
    }

    #[test]
    fn direct_comparison_uses_distinct_string_cursors() {
        let source = r#"
def first_diff(a: str, b: str) -> int:
    n = min(len(a), len(b))
    for i in range(n):
        if a[i] != b[i]:
            return i
    return n
"#;
        let llvm = compile(source, &CompileOptions::default()).unwrap();
        assert_eq!(llvm.matches("call ptr @imre_str_bounds(").count(), 2);
        assert!(llvm.contains("call i64 @next_utf8_value("));
        assert!(!llvm.contains("call i32 @imre_str_equal("));
    }

    #[test]
    fn prefix_batches_require_a_pure_scalar_reduction() {
        for (body, batched) in [
            ("score -= ord(text[i])", true),
            ("if text[i] == '界':\n            score += 1", true),
            ("score = ord(text[i]) + score", true),
            ("score = ord(text[i]) - score", false),
            ("score += ord(text[i])\n        print(i)", false),
            ("score += ord(text[i]) * i", false),
            ("if i > 0:\n            score += ord(text[i])", false),
        ] {
            let source = format!(
                "def scan(text: str, n: int) -> int:\n    score = 0\n    for i in range(n):\n        {body}\n    return score\n"
            );
            let llvm = compile(&source, &CompileOptions::default()).unwrap();
            assert_eq!(
                llvm.contains("call i64 @imre_scalar_prefix("),
                batched,
                "{body}"
            );
        }
    }

    #[test]
    fn rebinding_either_operand_or_skipping_indices_precludes_cursor_reuse() {
        for (range, edit) in [
            ("n", "text = 'new'"),
            ("n", "i = 1"),
            ("0, n, 2", "pass"),
            ("len(text := 'other')", "pass"),
        ] {
            let source = format!(
                "def scan(text: str, n: int) -> None:\n    for i in range({range}):\n        print(ord(text[i]))\n        {edit}\n"
            );
            let llvm = compile(&source, &CompileOptions::default()).unwrap();
            assert!(!llvm.contains("call i64 @next_utf8_value("), "{source}");
        }
    }
}
