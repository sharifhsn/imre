//! Keep delimited fields as spans when a private list only supplies its
//! length and fragments of discarded writes. Indices are checked at use.
use super::*;
use crate::ir::{Function, TextOperation, rewrite_statements, walk_statements};

fn field(value: &Expr) -> Option<usize> {
    let ExprKind::Builtin(Builtin::ListGet(_), args) = &value.kind else {
        return None;
    };
    let [list, index] = args.as_slice() else {
        return None;
    };
    let ExprKind::Local(slot) = list.kind else {
        return None;
    };
    (value.ty == Type::Str
        && index.ty == Type::Int
        && matches!(index.kind, ExprKind::Local(_) | ExprKind::Int(_)))
    .then_some(slot)
}

fn strip_newlines(input: &Expr) -> Option<&Expr> {
    let ExprKind::Builtin(Builtin::Text(TextOperation::Strip(2)), args) = &input.kind else {
        return None;
    };
    let [source, chars] = args.as_slice() else {
        return None;
    };
    let ExprKind::Present(chars) = &chars.kind else {
        return None;
    };
    matches!(&chars.kind, ExprKind::Str(s) if s == "\n\r" || s == "\r\n").then_some(source)
}

pub(super) fn specialize(f: &mut Function, reads: &[usize], writes: &[usize]) {
    let mut parts = vec![0usize; reads.len()];
    walk_statements(&f.body, &mut |stmt| {
        let Statement::Expr(Expr {
            kind: ExprKind::Builtin(Builtin::TextWrite, args),
            ..
        }) = stmt
        else {
            return;
        };
        let ExprKind::Builtin(Builtin::FormatJoin, values) = &args[1].kind else {
            return;
        };
        // No intervening call, rebinding or mutation can invalidate a span
        // before the buffered write consumes it.
        if values
            .iter()
            .all(|e| matches!(e.kind, ExprKind::Str(_)) || field(e).is_some())
        {
            for slot in values.iter().filter_map(field) {
                parts[slot] += 1;
            }
        }
    });
    if !parts.iter().any(|n| *n > 0) {
        return;
    }
    walk_expressions(&f.body, &mut |e| {
        if let Some((slot, None)) = text::projection(e)
            && parts[slot] > 0
        {
            parts[slot] += 1;
        }
    });
    let mut rows = vec![false; reads.len()];
    rewrite_statements(&mut f.body, &mut |stmt| {
        if let Statement::Assign(slot, value) = stmt
            && parts[*slot] > 0
            && parts[*slot] == reads[*slot]
            && writes[*slot] == 1
            && !f.params.contains(slot)
            && let Some((source, byte)) = value.byte_split()
        {
            let strip = strip_newlines(source);
            let op = Builtin::SplitRowSource {
                byte,
                trim: strip.is_some(),
            };
            value.kind = ExprKind::Builtin(op, vec![strip.unwrap_or(source).clone()]);
            value.ty = Type::Str;
            f.locals[*slot] = Type::Str;
            rows[*slot] = true;
        }
    });
    walk_expressions_mut(&mut f.body, &mut |e| {
        if let ExprKind::Builtin(op @ (Builtin::Len | Builtin::ListGet(_)), args) = &mut e.kind
            && let ExprKind::Local(slot) = args[0].kind
            && rows[slot]
        {
            args[0].ty = Type::Str;
            *op = match op {
                Builtin::ListGet(origin) => Builtin::SplitRowPart(origin.take()),
                _ => Builtin::SplitTextLen,
            };
        }
    });
}

#[cfg(test)]
mod tests {
    use crate::{CompileOptions, compile};

    #[test]
    fn delimited_writes_keep_escaping_and_mutated_lists() {
        let source = "def f(i: int) -> None:\n    with open('out', 'w') as out:\n        for line in open('in'):\n            row = line.rstrip('\\r\\n').split(',')\n            if len(row) > i:\n                out.write('%s:%s' % (row[i], row[0]))\nf(1)\n";
        let llvm = compile(source, &CompileOptions::default()).unwrap();
        assert!(llvm.contains("call void @imre_row_prepare("));
        assert!(llvm.contains("call ptr @imre_text_readline_inline("));
        assert!(!llvm.contains("call ptr @imre_str_strip("));
        for stmt in [
            "print(row)",
            "row.append('x')",
            "row[i] = 'z'",
            "other = row",
        ] {
            let code = source.replace("out.write", &format!("{stmt}\n                out.write"));
            let llvm = compile(&code, &CompileOptions::default()).unwrap();
            assert!(!llvm.contains("call void @imre_row_prepare("), "{stmt}");
        }
    }
}
