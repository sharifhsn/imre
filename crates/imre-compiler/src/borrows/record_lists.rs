//! A separate proof for class -> list[class] -> class paths.
//!
//! Integer and reference writes can destroy other owners. They cannot
//! replace a list field or remove an element of an exact list of records.
//! Never publish this as a general rooted projection or a buffer snapshot.
use super::{Builtin, Expr, ExprKind, Module, Statement, Type, Types, ir};

fn record(types: &Types, ty: Type) -> bool {
    matches!(ty, Type::Class(_)) && !types.is_value_struct(ty)
}
fn records(types: &Types, ty: Type) -> bool {
    matches!(ty, Type::List(_)) && types.element(ty).is_some_and(|t| record(types, t))
}

pub(super) fn path_type(types: &Types, ty: Type) -> bool {
    record(types, ty) || records(types, ty)
}

fn local(value: &Expr) -> Option<usize> {
    if let ExprKind::Local(slot) = value.kind {
        Some(slot)
    } else {
        None
    }
}

/// These shapes have matching non-owning emission paths in LLVM.
/// In particular, a record-valued field is never an allowed edge.
pub(super) fn root(value: &Expr, types: &Types) -> Option<usize> {
    if !path_type(types, value.ty) {
        return None;
    }
    match &value.kind {
        ExprKind::Scope { value, .. } => root(value, types),
        ExprKind::Local(slot) => Some(*slot),
        ExprKind::Field(owner, _) if record(types, owner.ty) && records(types, value.ty) => {
            local(owner)
        }
        ExprKind::Builtin(op @ (Builtin::ListGet(_) | Builtin::SequenceGetInBounds), args)
            if let [list, index] = args.as_slice()
                && records(types, list.ty)
                && types.element(list.ty) == Some(value.ty)
                && index.ty == Type::Int
                && matches!(index.kind, ExprKind::Local(_) | ExprKind::Int(_)) =>
        {
            if let Some(slot) = local(list) {
                return Some(slot);
            }
            if matches!(op, Builtin::ListGet(_)) && matches!(list.kind, ExprKind::Field(..)) {
                return root(list, types);
            }
            None
        }
        _ => None,
    }
}

/// A closed cycle is safe exactly when none of its reachable instructions
/// can break the protected edges. Propagating *failures* over reverse call
/// edges reaches the fixed point even for mutually recursive functions.
/// An append keeps existing elements alive but may move their buffer.
/// Propagate the weaker guarantee to every caller, including recursive SCCs.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Stability {
    Unknown,
    Owners,
    Storage,
}

/// Preserve a separate fact for record-valued slots. Inheritance keeps
/// physical indices, so a write through a base also invalidates derived
/// views. Unrelated layouts sharing an index conservatively lose a bit.
#[derive(Clone, Copy)]
pub(super) struct Preservation {
    pub lists: Stability,
    pub fields: u64,
}

pub(super) fn stable(module: &Module) -> Option<Vec<Preservation>> {
    let types = &module.types;
    if !module
        .class_fields
        .iter()
        .flatten()
        .any(|&t| path_type(types, t))
        || module.has_threads()
    {
        return None;
    }
    let mut callers = vec![Vec::new(); module.functions.len()];
    let mut stable = Vec::with_capacity(callers.len() + 1);
    let mut failed = Vec::new();
    for (id, function) in module.functions.iter().chain([&module.entry]).enumerate() {
        let mut safe = true;
        let mut storage = true;
        let mut fields = u64::MAX;
        ir::walk_nodes(&function.body, &mut |node, _| {
            if !safe {
                return;
            }
            safe = match node {
                ir::Node::Statement(stmt) => match stmt {
                    Statement::SetField(target, i, _) | Statement::AugmentField(target, i, ..) => {
                        if let Type::Class(class) = target.ty
                            && matches!(module.class_fields[class].get(*i), Some(Type::Class(_)))
                        {
                            fields &= !1u64.wrapping_shl(*i as u32);
                        }
                        // A late-initialized exact integer may use its null
                        // word as the readiness bit. Neither setting it nor
                        // clearing it can release a record-list owner.
                        matches!(target.ty, Type::Class(class) if
                        module.class_fields[class].get(*i).is_some_and(|&ty| {
                            matches!(ty, Type::Int | Type::Float | Type::Bool | Type::Class(_))
                                || module.types.payload(ty) == Some(Type::Int)
                        }))
                    }
                    Statement::SetItem(_, list, ..) | Statement::AugmentItem(list, ..) => {
                        list.ty == Type::ListInt
                    }
                    _ => true,
                },
                ir::Node::Expression(expr) => match &expr.kind {
                    ExprKind::Call(callee, _)
                    | ExprKind::Construct {
                        initializer: callee,
                        ..
                    } => {
                        if let Some(edges) = callers.get_mut(*callee) {
                            edges.push(id);
                            true
                        } else {
                            false
                        }
                    }
                    ExprKind::Invoke { .. } | ExprKind::Bind(..) => false,
                    ExprKind::Builtin(op, args) => match op {
                        Builtin::Pop => args[0].ty == Type::ListInt,
                        Builtin::MutableGlobalSet(slot) | Builtin::GlobalSet(slot) => matches!(
                            module.globals.get(*slot),
                            Some(Type::Int | Type::Bool | Type::Float)
                        ),
                        Builtin::ExtensionImport(_) | Builtin::ExtensionCall { .. } => false,
                        _ => {
                            let contract = op.contract(args);
                            storage &= contract.preserves_list_storage()
                                || (matches!(op, Builtin::Append | Builtin::ListReserveRange)
                                    && args.first().is_some_and(|arg| arg.ty == Type::ListInt));
                            contract.preserves_owners()
                        }
                    },
                    _ => true,
                },
            }
        });
        if !safe || !storage || fields != u64::MAX {
            failed.push(id);
        }
        stable.push(Preservation {
            fields: if safe { fields } else { 0 },
            lists: if !safe {
                Stability::Unknown
            } else if storage {
                Stability::Storage
            } else {
                Stability::Owners
            },
        });
    }
    while let Some(id) = failed.pop() {
        let Some(edges) = callers.get(id) else {
            continue;
        };
        for &caller in edges {
            let lists = stable[caller].lists.min(stable[id].lists);
            let fields = stable[caller].fields & stable[id].fields;
            if stable[caller].lists != lists || stable[caller].fields != fields {
                stable[caller] = Preservation { lists, fields };
                failed.push(caller);
            }
        }
    }
    Some(stable)
}
