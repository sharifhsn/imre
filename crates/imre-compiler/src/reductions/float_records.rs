//! Structural proof for streaming a private floating-point record list.
//!
//! Preserve a single fill loop until its consumer has a chance to fuse
//! it. The emitter must additionally prove all participating methods can
//! execute on local scalar fields, with a side-effect-free retry path.

use crate::borrows::slices::indexed;
use crate::ir::{Builtin, CallArgs, Expr, ExprKind, Function, Module, Statement, Type};

pub(crate) fn local(value: &Expr, slot: usize) -> bool {
    matches!(value.kind, ExprKind::Local(id) if id == slot)
}

fn arguments(args: &CallArgs, slots: &[usize]) -> bool {
    args.values.len() == slots.len()
        && args.order.iter().copied().eq(0..slots.len())
        && args.values.iter().zip(slots).all(|(v, &s)| local(v, s))
}

fn call(value: &Expr, slots: &[usize]) -> Option<usize> {
    let ExprKind::Call(id, args) = &value.kind else {
        return None;
    };
    arguments(args, slots).then_some(*id)
}

/// Recognize an ordered fold initialized with the first element. Keep
/// arbitrary methods and any other use of the accumulator on the normal path.
fn fold_method(function: &Function) -> Option<usize> {
    let [list] = function.params.as_slice() else {
        return None;
    };
    let [
        Statement::Assign(first, get),
        loop_,
        Statement::Return(result),
    ] = function.body.as_slice()
    else {
        return None;
    };
    let ExprKind::Builtin(Builtin::ListGet(_), args) = &get.kind else {
        return None;
    };
    let [source, zero] = args.as_slice() else {
        return None;
    };
    let walk = indexed(loop_)?;
    let [Statement::Assign(target, update)] = walk.body else {
        return None;
    };
    if !local(source, *list)
        || zero.tagged_integer_literal() != Some(0)
        || !local(walk.source, *list)
        || walk.start != 1
        || walk.item == *first
        || target != first
        || !local(result, *first)
    {
        return None;
    }
    call(update, &[*first, walk.item])
}

pub(crate) struct Plan {
    pub count: usize,
    pub width: usize,
    pub construct: usize,
    pub maps: Vec<usize>,
    pub fold: usize,
}

impl Plan {
    pub(crate) fn analyze(module: &Module, f: &Function) -> Option<Self> {
        let Type::Class(class) = f.returns else {
            return None;
        };
        let fields = &module.class_fields[class];
        if !(1..=16).contains(&fields.len())
            || fields.iter().any(|&t| t != Type::Float)
            || module
                .class_metadata
                .get(class)
                .is_some_and(|m| m.value_struct || m.toml_hash)
        {
            return None;
        }
        let [
            Statement::Assign(list, init),
            Statement::Scope { body, .. },
            maps @ ..,
            Statement::Return(result),
        ] = f.body.as_slice()
        else {
            return None;
        };
        let ExprKind::Builtin(Builtin::ListForFill, sizes) = &init.kind else {
            return None;
        };
        let [
            Expr {
                kind: ExprKind::Local(count),
                ..
            },
        ] = sizes.as_slice()
        else {
            return None;
        };
        let [
            Statement::For {
                target,
                args,
                body,
                orelse,
                ..
            },
        ] = body.as_slice()
        else {
            return None;
        };
        let [Statement::Expr(append)] = body.as_slice() else {
            return None;
        };
        let ExprKind::Builtin(Builtin::Append, values) = &append.kind else {
            return None;
        };
        let [destination, item] = values.as_slice() else {
            return None;
        };
        let ExprKind::Construct {
            initializer,
            args: inputs,
        } = &item.kind
        else {
            return None;
        };
        if !f.params.contains(count)
            || f.locals[*count] != Type::Int
            || !matches!(args.as_slice(), [end] if local(end, *count))
            || !orelse.is_empty()
            || !local(destination, *list)
            || item.ty != f.returns
            || !arguments(inputs, &[*target])
        {
            return None;
        }
        let mut methods = Vec::new();
        for step in maps {
            let walk = indexed(step)?;
            if !local(walk.source, *list) || walk.start != 0 {
                return None;
            }
            let [Statement::Expr(transform)] = walk.body else {
                return None;
            };
            methods.push(call(transform, &[walk.item])?);
        }
        let fold = fold_method(&module.functions[call(result, &[*list])?])?;
        Some(Self {
            count: *count,
            width: fields.len(),
            construct: *initializer,
            maps: methods,
            fold,
        })
    }
}
