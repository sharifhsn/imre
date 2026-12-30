//! Lower calls to statically resolved native declarations. Keep the forwarding
//! function for indirect calls and sites that require argument permutation.

use crate::ir::{Builtin, ExprKind, Module, Statement, Type, walk_expressions_mut};
use std::collections::HashMap;

// Wire tags consumed by the runtime's extension handle conversions.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
#[repr(u8)]
pub(crate) enum Kind {
    None = 0,
    Int = 1,
    Bytes = 2,
    ListInt = 3,
    Callback = 4,
    Text = 5,
    TextOrBytes = 6,
    FloatArray = 7,
    FloatView = 8,
    ByteView = 9,
}

pub(crate) fn kind(types: &crate::types::Types, ty: Type) -> Option<Kind> {
    match ty {
        Type::None => Some(Kind::None),
        Type::Int => Some(Kind::Int),
        Type::Bytes => Some(Kind::Bytes),
        Type::FloatArray(_) => Some(Kind::FloatArray),
        Type::ByteView(_) => Some(Kind::ByteView),
        Type::FloatView(_) => Some(Kind::FloatView),
        Type::ListInt => Some(Kind::ListInt),
        Type::Callable(_) if types.signature(ty) == Some((vec![Type::Int], Type::Int)) => {
            Some(Kind::Callback)
        }
        Type::Str => Some(Kind::Text),
        ty if Some(ty) == types.union(&[Type::Str, Type::Bytes]) => Some(Kind::TextOrBytes),
        _ => None,
    }
}

pub(crate) fn specialize(module: &mut Module) -> bool {
    let mut exports = HashMap::new();
    for (id, function) in module.functions.iter().enumerate() {
        if let [Statement::Return(result)] = function.body.as_slice()
            && let ExprKind::Builtin(call @ Builtin::ExtensionCall { .. }, args) = &result.kind
            && args.len() == function.params.len()
            && args
                .iter()
                .zip(&function.params)
                .all(|(arg, &slot)| matches!(arg.kind, ExprKind::Local(id) if id == slot))
        {
            exports.insert(id, call.clone());
        }
    }
    if exports.is_empty() {
        return false;
    }
    for function in module.functions.iter_mut().chain([&mut module.entry]) {
        walk_expressions_mut(&mut function.body, &mut |expr| {
            let ExprKind::Call(id, args) = &mut expr.kind else {
                return;
            };
            let Some(export) = exports.get(id) else {
                return;
            };
            if !args.order.iter().copied().eq(0..args.values.len()) {
                return;
            }
            let mut call = export.clone();
            // For a concrete argument, describe its native type directly so
            // the caller needn't create and destroy a tagged union.
            if let Builtin::ExtensionCall { kinds, origin, .. } = &mut call {
                *origin = args.site.fixed().cloned().map(Box::new);
                for (kind, value) in kinds.iter_mut().zip(&mut args.values) {
                    if *kind == Kind::TextOrBytes
                        && let ExprKind::Builtin(Builtin::UnionInject, inner) = &mut value.kind
                    {
                        *kind = match inner[0].ty {
                            Type::Str => Kind::Text,
                            Type::Bytes => Kind::Bytes,
                            _ => continue,
                        };
                        *value = inner.pop().unwrap();
                    }
                }
            }
            expr.kind = ExprKind::Builtin(call, std::mem::take(&mut args.values));
        });
    }
    true
}
