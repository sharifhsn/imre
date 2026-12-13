//! An emptiness test on an intersection of exact strings needs only a
//! borrowed membership probe. Keep the original split input alive at the
//! producer and consult the set at the consumer (it may have changed).

use super::*;
use crate::ir::{Function, TextOperation, rewrite_statements};
use ruff_python_ast::CmpOp;

fn test(e: &Expr) -> Option<(usize, &Expr, bool)> {
    let (intersection, empty) = match &e.kind {
        ExprKind::Builtin(Builtin::Bool, args) => (args.first()?, false),
        ExprKind::Compare(values, ops) => {
            let [len, zero] = values.as_slice() else {
                return None;
            };
            if !matches!(&zero.kind, ExprKind::Int(n) if n == "0") {
                return None;
            }
            let ExprKind::Builtin(Builtin::Len, args) = &len.kind else {
                return None;
            };
            let empty = match ops.as_slice() {
                [CmpOp::Eq | CmpOp::LtE] => true,
                [CmpOp::NotEq | CmpOp::Gt] => false,
                _ => return None,
            };
            (&args[0], empty)
        }
        _ => return None,
    };
    let ExprKind::Builtin(Builtin::KeyIntersection, inputs) = &intersection.kind else {
        return None;
    };
    let ExprKind::Local(slot) = inputs[1].kind else {
        return None;
    };
    Some((slot, &inputs[0], empty))
}

/// Replacing a single ASCII character with the separator only adds split
/// points. If we strip afterwards, the separator must itself be whitespace.
fn source(e: &Expr) -> Option<(&Expr, Builtin)> {
    let (mut text, sep) = e.byte_split()?;
    let mut strip = false;
    if imre_ast::strings::python_whitespace(char::from(sep))
        && let ExprKind::Builtin(Builtin::Text(TextOperation::Strip(0)), args) = &text.kind
        && args.len() == 1
    {
        strip = true;
        text = &args[0];
    }
    // The native scanner supports three needles. Earlier transformations
    // remain ordinary string operations when we run out of needles.
    let mut separators = [sep; 3];
    for byte in &mut separators[1..] {
        let ExprKind::Builtin(Builtin::StringReplace, args) = &text.kind else {
            break;
        };
        let [input, old, new] = args.as_slice() else {
            break;
        };
        let (ExprKind::Str(old), ExprKind::Str(new)) = (&old.kind, &new.kind) else {
            break;
        };
        if old.len() != 1 || new.as_bytes() != [sep] {
            break;
        }
        *byte = old.as_bytes()[0];
        text = input;
    }
    (text.ty == Type::Str).then_some((text, Builtin::SetSplitOverlap(separators, strip)))
}

pub(super) fn specialize(f: &mut Function, reads: &[usize], writes: &[usize]) {
    let mut candidates = std::collections::HashMap::new();
    walk_expressions(&f.body, &mut |e| {
        if let Some((slot, _, _)) = test(e)
            && reads[slot] == 1
            && writes[slot] == 1
        {
            candidates.insert(slot, None);
        }
    });
    if candidates.is_empty() {
        return;
    }
    rewrite_statements(&mut f.body, &mut |stmt| {
        if let Statement::Assign(slot, value) = stmt
            && let Some(candidate) = candidates.get_mut(slot)
            && let Some((source, op)) = source(value)
        {
            *value = source.clone();
            f.locals[*slot] = Type::Str;
            *candidate = Some(op);
        }
    });
    walk_expressions_mut(&mut f.body, &mut |e| {
        if let Some((slot, receiver, empty)) = test(e)
            && let Some(Some(op)) = candidates.remove(&slot)
        {
            let found = Expr {
                ty: Type::Bool,
                kind: ExprKind::Builtin(op, vec![receiver.clone(), Expr::local(slot, Type::Str)]),
            };
            *e = if empty { Expr::not(found) } else { found };
        }
    });
}

#[cfg(test)]
mod tests {
    #[test]
    fn borrow_private_fields_without_moving_observable_operations() {
        let compile = |body: &str| crate::compile(body, &crate::CompileOptions::default()).unwrap();
        let input = include_str!("../../../../tests/fixtures/containers/borrowed_set_fields.py");
        let ir = compile(input);
        for call in [
            "call i32 @imre_set_split_overlap",
            "call i32 @imre_str_field_in_set",
            "call i64 @imre_str_field_int",
        ] {
            assert!(ir.contains(call), "missing {call}");
        }
        let escaped = "fields = 'a b'.split(' ')\ncopy = fields\ncopy.append('c')\nprint(len({'c'}.intersection(fields)) == 0)\n";
        assert!(!compile(escaped).contains("call i32 @imre_set_split_overlap"));
        let repeated = "fields = '1000 2000'.split(' ')\nprint(int(fields[0]))\nprint(fields[1] is fields[1])\n";
        assert!(!compile(repeated).contains("call void @imre_str_field_spans"));
    }
}
