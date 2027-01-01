//! Specialize direct calls that observe only the truth of a scalar choice.
//!
//! A caller that stores the value can observe the exact selected operand.
//! Preserve the original entry and its ABI for all those users. Only an
//! explicit, compiler-checked bool conversion can select a predicate entry.

use crate::ir::{self, Builtin, Expr, ExprKind, Function, Module, Statement, Type};
use crate::types::Types;

fn scalar(types: &Types, ty: Type) -> bool {
    let primitive = |t| matches!(t, Type::Int | Type::Bool | Type::BoolLiteral(_));
    primitive(ty)
        || types
            .members(ty)
            .is_some_and(|items| items.into_iter().all(primitive))
}

/// A custom truth method can have effects and even change its answer between
/// the short circuit and the caller. Keep that whole operation in the callee.
/// For native scalars use the common checked branch plan, preserving source
/// order, exception sites and the number of evaluations of each operand.
fn predicate(types: &Types, expr: &Expr) -> Option<Expr> {
    if !scalar(types, expr.ty) {
        return None;
    }
    let kind = match &expr.kind {
        ExprKind::Builtin(Builtin::UnionInject, args) if let [item] = args.as_slice() => {
            return predicate(types, item);
        }
        ExprKind::BooleanValue(and, left, right, None) => ExprKind::Boolean(
            *and,
            vec![predicate(types, left)?, predicate(types, right)?],
        ),
        ExprKind::Conditional(test, yes, no) => ExprKind::Conditional(
            test.clone(),
            Box::new(predicate(types, yes)?),
            Box::new(predicate(types, no)?),
        ),
        _ if expr.ty == Type::Bool => return Some(expr.clone()),
        _ if !matches!(expr.ty, Type::Union(_)) => {
            ExprKind::Builtin(Builtin::Bool, vec![expr.clone()])
        }
        // A stored choice already paid for a tag. Do not duplicate a
        // function merely to move its unpacking to the other side of a call.
        _ => return None,
    };
    Some(Expr {
        ty: Type::Bool,
        kind,
    })
}

fn specialize_result(types: &Types, original: &Function) -> Option<Function> {
    let mut function = original.clone();
    let mut changed = false;
    let mut valid = true;
    ir::rewrite_statements(&mut function.body, &mut |stmt| {
        if valid && let Statement::Return(value) = stmt {
            if let Some(projected) = predicate(types, value) {
                changed = true;
                *value = projected;
            } else {
                valid = false;
            }
        }
    });
    function.returns = Type::Bool;
    (valid && changed).then_some(function)
}

fn tested_call(expr: &Expr) -> Option<usize> {
    if let ExprKind::Builtin(Builtin::Bool, args) = &expr.kind
        && let [operand] = args.as_slice()
        && let ExprKind::Call(target, _) = operand.kind
    {
        Some(target)
    } else {
        None
    }
}

pub(crate) fn specialize(module: &mut Module) -> Vec<usize> {
    let candidate =
        |f: &Function| matches!(f.returns, Type::Union(_)) && scalar(&module.types, f.returns);
    if !module.functions.iter().any(candidate) {
        return Vec::new();
    }
    let mut requested = vec![false; module.functions.len()];
    for f in module.functions.iter().chain([&module.entry]) {
        ir::walk_expressions(&f.body, &mut |expr| {
            if let Some(id) = tested_call(expr) {
                requested[id] = true;
            }
        });
    }
    let mut variants = vec![None; requested.len()];
    let mut origins = Vec::new();
    for (id, used) in requested.into_iter().enumerate() {
        if !used || module.recursive_functions.contains(&id) || !candidate(&module.functions[id]) {
            continue;
        }
        let Some(variant) = specialize_result(&module.types, &module.functions[id]) else {
            continue;
        };
        let index = module.functions.len();
        if !module.source_frames.is_empty() {
            let frame = module.source_frames[id].clone();
            module.source_frames.insert(index, frame);
        }
        module.functions.push(variant);
        variants[id] = Some(index);
        origins.push(id);
    }
    if !origins.is_empty() {
        for f in module.functions.iter_mut().chain([&mut module.entry]) {
            ir::walk_expressions_mut(&mut f.body, &mut |expr| {
                if let Some(id) = tested_call(expr)
                    && let Some(target) = variants[id]
                    && let ExprKind::Builtin(_, args) = &mut expr.kind
                {
                    let mut call = args.pop().unwrap();
                    let ExprKind::Call(callee, _) = &mut call.kind else {
                        unreachable!()
                    };
                    *callee = target;
                    call.ty = Type::Bool;
                    *expr = call;
                }
            });
        }
    }
    origins
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lower(source: &str) -> Module {
        let graph = crate::modules::SourceGraph::single(source).unwrap();
        crate::frontend::lower(&graph).unwrap()
    }

    #[test]
    fn project_only_the_test_and_preserve_the_value_abi() {
        let mut module = lower(
            "def choose(flag: bool, x: int, y: int) -> bool | int:
    return flag and (x or y)
print(bool(choose(True, 0, 5)), choose(False, 3, 4))
if choose(False, 0, 2):
    print(5)
",
        );
        let start = module.functions.len();
        let origins = specialize(&mut module);
        assert_eq!(origins.len(), 1);
        assert_eq!(module.functions.len(), start + 1);
        assert!(matches!(
            module.functions[origins[0]].returns,
            Type::Union(_)
        ));
        assert_eq!(module.functions[start].returns, Type::Bool);
        let mut calls = Vec::new();
        ir::walk_expressions(&module.entry.body, &mut |e| {
            if let ExprKind::Call(id, _) = e.kind {
                calls.push(id);
            }
        });
        assert_eq!(calls, [start, origins[0], start]);
        ir::walk_expressions(&module.functions[start].body, &mut |expr| {
            assert!(!matches!(expr.ty, Type::Union(_)));
        });
        crate::verify::module(&module).unwrap();
    }

    #[test]
    fn stored_results_do_not_create_an_extra_entry() {
        let mut module = lower(
            "def choose(flag: bool, n: int) -> bool | int:
    return flag and n
print(choose(True, 8))
",
        );
        assert!(specialize(&mut module).is_empty());
    }
}
