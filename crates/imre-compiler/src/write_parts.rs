//! Expose fixed string joins and discarded writes to the concatenation lowering.

use crate::ir::{
    Binary, Builtin, Expr, ExprKind, Function, Module, Statement, Type, rewrite_statements,
};

struct Write {
    file_parameter: usize,
    suffix: Option<Expr>,
}

/// A single write can consume the caller's fragments directly when its helper
/// has no observable frame and the receiver already precedes the text.
pub(crate) fn specialize(module: &mut Module) {
    for function in module.functions.iter_mut().chain([&mut module.entry]) {
        crate::ir::walk_expressions_mut(&mut function.body, &mut |expr| {
            if let Some(parts) = percent_fragments(expr) {
                expr.kind = ExprKind::Builtin(Builtin::FormatJoin, parts);
            } else {
                fixed_join(expr);
            }
        });
    }
    let writes: Vec<_> = module
        .functions
        .iter()
        .enumerate()
        .map(|(id, function)| {
            if module.source_frames.get(id).is_some_and(Option::is_some) {
                None
            } else {
                write_wrapper(function)
            }
        })
        .collect();
    if writes.iter().any(Option::is_some) {
        for function in module.functions.iter_mut().chain([&mut module.entry]) {
            rewrite_statements(&mut function.body, &mut |stmt| fuse(stmt, &writes));
        }
    }
}

/// Exact text needs no conversion for %s. Allow a decimal integer as
/// the last operand only, since its digit limit check must run *after*
/// evaluating all tuple items. Leave general formatting and errors intact.
fn percent_fragments(expr: &Expr) -> Option<Vec<Expr>> {
    let ExprKind::Builtin(Builtin::PercentFormat, args) = &expr.kind else {
        return None;
    };
    let [template, tuple] = args.as_slice() else {
        return None;
    };
    let (ExprKind::Str(template), ExprKind::Tuple(items)) = (&template.kind, &tuple.kind) else {
        return None;
    };
    if !(2..=32).contains(&items.len()) {
        return None;
    }
    let mut inputs = items.iter();
    let mut parts = Vec::new();
    let mut text = String::new();
    let mut chars = template.chars();
    while let Some(ch) = chars.next() {
        if ch != '%' {
            text.push(ch);
            continue;
        }
        let conversion = chars.next()?;
        if conversion == '%' {
            text.push('%');
            continue;
        }
        if !text.is_empty() {
            parts.push(Expr {
                ty: Type::Str,
                kind: ExprKind::Str(std::mem::take(&mut text)),
            });
        }
        let item = inputs.next()?;
        parts.push(match (conversion, item.ty) {
            ('s', Type::Str) => item.clone(),
            ('d' | 'i' | 'u', Type::Int) if inputs.len() == 0 => Expr {
                ty: Type::Str,
                kind: ExprKind::Builtin(Builtin::Str(None), vec![item.clone()]),
            },
            _ => return None,
        });
    }
    if !text.is_empty() {
        parts.push(Expr {
            ty: Type::Str,
            kind: ExprKind::Str(text),
        });
    }
    (inputs.len() == 0).then_some(parts)
}

/// A literal separator has no effects and a fixed list cannot escape the
/// join. Keep each field's evaluation point and coalesce adjacent literals.
/// Limit expansion since each fragment has its own entry-block scratch.
fn fixed_join(expr: &mut Expr) {
    let ExprKind::Builtin(Builtin::StringJoin, args) = &mut expr.kind else {
        return;
    };
    let [sep, list] = args.as_mut_slice() else {
        return;
    };
    let (ExprKind::Str(text), ExprKind::List(items)) = (&sep.kind, &mut list.kind) else {
        return;
    };
    if !(2..=32).contains(&items.len())
        || !(1..=24).contains(&text.len())
        || items
            .iter()
            .any(|v| v.ty != Type::Str || v.spread_operand().is_some())
    {
        return;
    }
    let mut parts: Vec<Expr> = Vec::new();
    let mut push = |field: Expr| {
        if let ExprKind::Str(s) = &field.kind
            && let Some(ExprKind::Str(prev)) = parts.last_mut().map(|e| &mut e.kind)
        {
            prev.push_str(s);
        } else {
            parts.push(field);
        }
    };
    for (i, item) in items.drain(..).enumerate() {
        if i != 0 {
            push(Expr {
                ty: Type::Str,
                kind: ExprKind::Str(text.clone()),
            });
        }
        push(item);
    }
    expr.kind = ExprKind::Builtin(Builtin::FormatJoin, parts);
}

/// Accept exactly one write of a parameter with an optional literal suffix.
fn write_wrapper(function: &Function) -> Option<Write> {
    if function.params.len() != 2 || function.returns != Type::None {
        return None;
    }
    let body = match function.body.as_slice() {
        [
            body @ ..,
            Statement::Return(Expr {
                kind: ExprKind::None,
                ..
            }),
        ] => body,
        body => body,
    };
    let [
        Statement::Expr(Expr {
            kind: ExprKind::Builtin(Builtin::TextWrite, args),
            ..
        }),
    ] = body
    else {
        return None;
    };
    let [file, text] = args.as_slice() else {
        return None;
    };
    let ExprKind::Local(file) = file.kind else {
        return None;
    };
    let (value, suffix) = match text.string_addends() {
        Some((left, right)) if matches!(right.kind, ExprKind::Str(_)) => {
            (left, Some(right.clone()))
        }
        _ => (text, None),
    };
    let ExprKind::Local(value) = value.kind else {
        return None;
    };
    let file_parameter = function.params.iter().position(|&slot| slot == file)?;
    (function.params[1 - file_parameter] == value).then_some(Write {
        file_parameter,
        suffix,
    })
}

/// Keep the call when a value escapes, the argument order differs, or the
/// caller already has a materialized string.
fn fuse(statement: &mut Statement, writes: &[Option<Write>]) {
    if let Statement::Expr(call) = statement
        && let ExprKind::Call(id, args) = &mut call.kind
        && let Some(write) = &writes[*id]
        && args.values.len() == 2
        && args.order[write.file_parameter] == 0
        && args.values[1].string_addends().is_some()
    {
        let mut args = std::mem::take(&mut args.values);
        if let Some(suffix) = &write.suffix {
            let text = args.pop().unwrap();
            args.push(Expr {
                ty: Type::Str,
                kind: ExprKind::Binary(Binary::Add, Box::new(text), Box::new(suffix.clone()), None),
            });
        }
        *call = Expr {
            ty: Type::Int,
            kind: ExprKind::Builtin(Builtin::TextWrite, args),
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn percent_rows_preserve_argument_order_and_checked_conversions() {
        let source = "def row(a: str, b: str, n: int) -> None:\n    print('%% %s %s' % (a, b))\n    print('%s %d' % (a, n))\n    print('%d %s' % (n, b))\n    print('%s %3d' % (a, n))\n";
        for plain_native in [false, true] {
            let llvm = crate::compile(
                source,
                &crate::CompileOptions {
                    plain_native,
                    ..Default::default()
                },
            )
            .unwrap();
            assert_eq!(
                llvm.matches("call ptr @imre_str_percent_tuple(").count(),
                if plain_native { 4 } else { 2 }
            );
        }
    }

    #[test]
    fn fixed_rows_print_fragments_without_a_temporary_list() {
        let source = "def row(n: int, fields: list[str]) -> None:\n    print(':'.join(['x', str(n), 'z']))\n    print(':'.join(fields))\n";
        for plain_native in [false, true] {
            let llvm = crate::compile(
                source,
                &crate::CompileOptions {
                    plain_native,
                    ..Default::default()
                },
            )
            .unwrap();
            assert_eq!(llvm.contains("call i32 @imre_print_parts("), !plain_native);
            assert_eq!(
                llvm.matches("call ptr @imre_str_join(").count(),
                if plain_native { 2 } else { 1 }
            );
        }
    }

    #[test]
    fn fuse_only_discarded_writes_in_source_order() {
        let source = "from typing import TextIO\ndef line(file: TextIO, text: str) -> None:\n    file.write(text + '\\n')\ndef report(file: TextIO, item: str) -> None:\n    line(file, 'A' + item)\n    line(text='B' + item, file=file)\n    line(file, item)\n";
        for tracked in [false, true] {
            let source = if tracked {
                format!("import sys\n{source}\nsys.setrecursionlimit(1100)\n")
            } else {
                source.to_owned()
            };
            let graph = crate::modules::SourceGraph::single(&source).unwrap();
            let mut module = crate::frontend::lower(&graph).unwrap();
            let target = module
                .functions
                .iter()
                .position(|function| write_wrapper(function).is_some())
                .unwrap();
            let count = |module: &Module| {
                let mut calls = 0;
                for function in &module.functions {
                    crate::ir::walk_expressions(&function.body, &mut |value| {
                        calls += usize::from(
                            matches!(value.kind, ExprKind::Call(id, _) if id == target),
                        );
                    });
                }
                calls
            };
            assert_eq!(count(&module), 3);
            assert_eq!(
                module
                    .source_frames
                    .get(target)
                    .is_some_and(Option::is_some),
                tracked
            );
            specialize(&mut module);
            assert_eq!(count(&module), if tracked { 3 } else { 2 });
            crate::verify::module(&module).unwrap();
        }
    }
}
