//! Flat record storage: which `list[C]` types get a typed contiguous container.
//!
//! A record list normally lowers to `List<object>`: every read is a `castclass`, every
//! element a pointer, and generic runtime helpers may see it. For a record class `C`
//! whose lists only ever meet the operations lowered here (length, truth, indexed reads,
//! append, list displays) and otherwise only move between locals, call arguments and
//! returns of exactly the same type, `list[C]` becomes `__imre_list_C { C[] items; int
//! count; }` with direct IL for those operations.
//!
//! The decision is program-wide, per class, and never converts layouts at run time: one
//! use outside the supported set anywhere (a generic runtime helper, `is`, iteration
//! protocol, slicing, a tuple, dict, field or global holding the list, a widening store,
//! ...) keeps every `list[C]` (and every outer list of them) in the
//! generic world. Outer lists such as `list[list[C]]` stay `List<object>` holding container
//! objects, so their uses are held to the same rules: no generic helper may ever see a
//! container.
//!
//! Exported entry-module functions keep their `object` signatures and `castclass` a
//! `list[C]` argument to the container exactly as they do record arguments, so a host
//! calling an export directly must pass the compiler's own container.
//!
//! `IMRE_FLAT_STATS=1` prints each class's decision and the first rejected use.

use std::collections::HashSet;

use crate::ir::{self, Builtin, Expr, ExprKind, Function, Module, Node, Statement, Type};

/// The record class whose lists `ty` carries, and whether `ty` is `list[C]` itself
/// (rather than an outer list of such lists).
pub(super) fn carried_class(module: &Module, ty: Type) -> Option<(usize, bool)> {
    let Type::List(_) = ty else { return None };
    match module.types.element(ty)? {
        Type::Class(c) => Some((c, true)),
        inner @ Type::List(_) => carried_class(module, inner).map(|(c, _)| (c, false)),
        _ => None,
    }
}

fn list_receiver_op(b: &Builtin) -> bool {
    matches!(
        b,
        Builtin::Len
            | Builtin::Bool
            | Builtin::Append
            | Builtin::SequenceGetInBounds
            | Builtin::ListGetBoundedInBounds { .. }
            | Builtin::ListGet(_)
            | Builtin::ListGetBounded { .. }
    )
}

struct Ctx<'a> {
    module: &'a Module,
    function: &'a Function,
}

impl Ctx<'_> {
    fn local(&self, slot: usize) -> Option<Type> {
        self.function.locals.get(slot).copied()
    }

    /// Formal parameter type receiving source-ordered argument `k` of a call.
    fn formal(&self, callee: usize, args: &ir::CallArgs, k: usize, shift: usize) -> Option<Type> {
        let callee = self.module.functions.get(callee)?;
        let p = args.order.iter().position(|&i| i == k)?;
        let slot = *callee.params.get(p + shift)?;
        callee.locals.get(slot).copied()
    }

    /// Whether carried `child` may appear as an operand of `parent`.
    fn allowed_under(&self, parent: &Expr, child: &Expr) -> bool {
        let same = |ty: Option<Type>| ty == Some(child.ty);
        match &parent.kind {
            ExprKind::Bind(slot, _) => same(self.local(*slot)),
            ExprKind::Scope { .. } => parent.ty == child.ty,
            ExprKind::Conditional(cond, ..) => {
                std::ptr::eq(&**cond, child) || parent.ty == child.ty
            }
            ExprKind::Unary(ruff_python_ast::UnaryOp::Not, _) => true,
            ExprKind::List(_) => self.module.types.element(parent.ty) == Some(child.ty),
            ExprKind::Call(callee, args) => args
                .values
                .iter()
                .position(|a| std::ptr::eq(a, child))
                .is_some_and(|k| same(self.formal(*callee, args, k, 0))),
            ExprKind::Construct { initializer, args } => args
                .values
                .iter()
                .position(|a| std::ptr::eq(a, child))
                .is_some_and(|k| same(self.formal(*initializer, args, k, 1))),
            ExprKind::Builtin(Builtin::RegisteredLocation(..), _) => parent.ty == child.ty,
            ExprKind::Builtin(b, args) if list_receiver_op(b) => {
                args.first().is_some_and(|a| std::ptr::eq(a, child))
                    || matches!(b, Builtin::Append)
                        && args.get(1).is_some_and(|a| std::ptr::eq(a, child))
                        && args
                            .first()
                            .and_then(|list| self.module.types.element(list.ty))
                            == Some(child.ty)
            }
            _ => false,
        }
    }

    /// Statement operands that may hold a carried list, with the slot type they flow to
    /// (`None` for a truth test or a discarded value).
    fn statement_slots<'s>(&self, statement: &'s Statement, out: &mut Vec<(&'s Expr, Option<Type>)>) {
        match statement {
            Statement::Assign(slot, e) => out.push((e, self.local(*slot))),
            Statement::Return(e) => out.push((e, Some(self.function.returns))),
            Statement::Expr(e) | Statement::If(e, ..) | Statement::While(e, ..) => {
                out.push((e, None))
            }
            _ => {}
        }
    }
}

pub(super) fn analyze(module: &Module, record_eligible: &[bool]) -> Vec<bool> {
    let classes = module.class_fields.len();
    let mut typed: Vec<bool> = (0..classes)
        .map(|c| record_eligible.get(c).copied().unwrap_or(false))
        .collect();
    let mut reasons: Vec<Option<String>> = vec![None; classes];
    let mut seen = vec![false; classes];
    let mut reject = |c: usize, why: String| {
        if typed.get(c).copied().unwrap_or(false) {
            typed[c] = false;
            reasons[c] = Some(why);
        }
    };
    let functions: Vec<&Function> = module.functions.iter().chain([&module.entry]).collect();
    for (index, &function) in functions.iter().enumerate() {
        let ctx = Ctx { module, function };
        let mut slots: Vec<(&Expr, Option<Type>)> = Vec::new();
        ir::walk_nodes(&function.body, &mut |node, parent| match node {
            Node::Statement(statement) => {
                ctx.statement_slots(statement, &mut slots);
                match statement {
                    Statement::Move(a, b) => {
                        let (ta, tb) = (ctx.local(*a), ctx.local(*b));
                        if ta != tb {
                            for t in [ta, tb].into_iter().flatten() {
                                if let Some((c, _)) = carried_class(module, t) {
                                    reject(c, format!("f{index}: move between types"));
                                }
                            }
                        }
                    }
                    Statement::IterNext { key, value, .. } => {
                        for slot in [Some(*key), *value].into_iter().flatten() {
                            if let Some((c, _)) = ctx.local(slot).and_then(|t| carried_class(module, t)) {
                                reject(c, format!("f{index}: iteration target"));
                            }
                        }
                    }
                    _ => {}
                }
            }
            Node::Expression(expression) => {
                let Some((c, _)) = carried_class(module, expression.ty) else {
                    return;
                };
                if let Some(flag) = seen.get_mut(c) {
                    *flag = true;
                }
                let ok = match parent {
                    Some(p) => ctx.allowed_under(p, expression),
                    None => slots
                        .iter()
                        .rev()
                        .find(|(e, _)| std::ptr::eq(*e, expression))
                        .is_some_and(|(_, slot)| slot.is_none_or(|t| t == expression.ty)),
                };
                if !ok {
                    let site = match parent.map(|p| &p.kind) {
                        Some(ExprKind::Builtin(b, _)) => format!("builtin {:?}", std::mem::discriminant(b)),
                        Some(other) => format!("operand of {:?}", std::mem::discriminant(other)),
                        None => "statement operand".to_owned(),
                    };
                    let site: String = site.chars().take(120).collect();
                    reject(c, format!("f{index}: {site}"));
                }
            }
        });
        // A carried list nested in a tuple, dict, set, optional or union local is reachable
        // by generic code.
        for &ty in function.locals.iter().chain([&function.returns]) {
            nested_reject(module, ty, false, &mut |c, why| reject(c, format!("f{index}: {why}")));
        }
    }
    // Record fields are published through `Instance.Fields`, and globals through generic
    // static slots, so neither may hold a container.
    for c in 0..classes {
        for &ty in &module.class_fields[c] {
            nested_reject(module, ty, true, &mut |cc, why| reject(cc, format!("class {c} field: {why}")));
        }
    }
    for &ty in &module.globals {
        nested_reject(module, ty, true, &mut |c, why| reject(c, format!("global: {why}")));
    }
    if std::env::var_os("IMRE_FLAT_STATS").is_some_and(|v| !v.is_empty() && v != "0") {
        for c in 0..classes {
            let name = module.class_metadata.get(c).map_or("?", |m| m.qualified_name.as_str());
            match &reasons[c] {
                None if !seen[c] => eprintln!("imre flat: class {c} {name}: no lists"),
                None if typed[c] => eprintln!("imre flat: class {c} {name}: typed list"),
                None => eprintln!("imre flat: class {c} {name}: not a record class"),
                Some(why) => eprintln!("imre flat: class {c} {name}: generic list ({why})"),
            }
        }
    }
    typed
}

/// Types that hold a carried list other than directly (or via outer lists, unless
/// `direct` is also forbidden).
fn nested_reject(module: &Module, ty: Type, direct: bool, reject: &mut impl FnMut(usize, String)) {
    if let Some((c, _)) = carried_class(module, ty) {
        if direct {
            reject(c, "stored list".to_owned());
        }
        return;
    }
    let mut seen = HashSet::new();
    find_nested(module, ty, &mut seen, reject);
}

fn find_nested(
    module: &Module,
    ty: Type,
    seen: &mut HashSet<Type>,
    reject: &mut impl FnMut(usize, String),
) {
    if !seen.insert(ty) {
        return;
    }
    if let Some((c, _)) = carried_class(module, ty) {
        reject(c, "list nested in a container".to_owned());
        return;
    }
    // Record classes are checked through their own fields.
    if matches!(ty, Type::Class(_)) {
        return;
    }
    let types = &module.types;
    let mut inner: Vec<Type> = types.members(ty).unwrap_or_default();
    inner.extend(types.payload(ty));
    inner.extend(types.element(ty));
    if let Some((k, v)) = types.mapping(ty) {
        inner.extend([k, v]);
    }
    inner.extend(types.fields(ty).unwrap_or_default());
    inner.extend(types.len_tuple_fields(ty).unwrap_or_default());
    for t in inner {
        find_nested(module, t, seen, reject);
    }
}
