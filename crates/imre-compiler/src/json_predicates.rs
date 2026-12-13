//! A private JSON document read only by one literal comparison can carry the
//! comparison result. Keep the load and lookup separate: parsing can fail
//! even on a path that never executes the lookup.
use crate::ir::{self, Builtin, Expr, ExprKind, Function, Module, Statement, Type};

pub(crate) fn specialize(module: &mut Module) {
    if module.source_frames.is_empty() {
        for function in module.functions.iter_mut().chain([&mut module.entry]) {
            predicates(function);
        }
    }
}

fn project(value: &mut Expr, key: &str, literal: &str) {
    if let ExprKind::Builtin(op @ Builtin::JsonLoads, args) = &mut value.kind
        && args[0].ty == Type::Str
    {
        *op = Builtin::JsonLoadsPredicate(key.to_owned(), literal.to_owned());
    }
}

fn predicates(function: &mut Function) {
    let mut comparisons = Vec::new();
    ir::walk_expressions_mut(&mut function.body, &mut |e| {
        if e.ty == Type::Bool
            && let ExprKind::Builtin(Builtin::JsonSelect(path), args) = &mut e.kind
            && let [key] = path.as_slice()
            && let [row, literal] = args.as_mut_slice()
            && let ExprKind::Str(text) = &literal.kind
        {
            if let ExprKind::Local(slot) = row.kind {
                comparisons.push((slot, key.clone(), text.clone()));
            } else {
                project(row, key, text);
            }
        }
    });
    if comparisons.is_empty() {
        return;
    }

    // Walk backwards from each comparison. Every read, including one in a
    // handler or another consumer, has to be accounted for. Other producers
    // may still store ordinary documents in these locals.
    let (reads, _) = function.local_uses();
    let mut sources = vec![Vec::new(); reads.len()];
    ir::walk_statements(&function.body, &mut |s| match s {
        Statement::Move(dst, src)
        | Statement::Assign(
            dst,
            Expr {
                kind: ExprKind::Local(src),
                ..
            },
        ) => {
            sources[*dst].push(*src);
        }
        _ => {}
    });
    let mut selected = vec![None; reads.len()];
    for (slot, key, literal) in &comparisons {
        let mut pending = vec![*slot];
        while let Some(i) = pending.pop() {
            if reads[i] == 1 && selected[i].is_none() {
                selected[i] = Some((key, literal));
                pending.extend(&sources[i]);
            }
        }
    }
    ir::rewrite_statements(&mut function.body, &mut |s| {
        if let Statement::Assign(dst, value) = s
            && let Some((key, literal)) = selected[*dst]
        {
            project(value, key, literal);
        }
    });
}

#[test]
fn only_private_predicate_inputs_project() {
    let source = include_str!("../../../tests/fixtures/iterator_pipelines/json_predicate.py");
    let llvm = crate::compile(source, &crate::CompileOptions::default()).unwrap();
    assert_eq!(
        llvm.matches("call ptr @imre_json_loads_predicate(").count(),
        2
    );
    assert_eq!(llvm.matches("call ptr @imre_json_loads(").count(), 1);
}

#[test]
fn only_compatible_line_consumers_can_discard_the_bytes() {
    let source = include_str!("../../../tests/fixtures/iterator_pipelines/json_lines.py");
    let llvm = crate::compile(source, &crate::CompileOptions::default()).unwrap();
    assert!(llvm.contains("call ptr @imre_json_readline("));
    assert!(llvm.contains("call ptr @imre_json_load_line("));
    assert!(llvm.contains("call ptr @imre_text_readline("));
    assert!(llvm.contains("call ptr @imre_json_loads_predicate("));
}
