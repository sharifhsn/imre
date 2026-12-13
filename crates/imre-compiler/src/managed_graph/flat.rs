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
    fn statement_slots<'s>(
        &self,
        statement: &'s Statement,
        out: &mut Vec<(&'s Expr, Option<Type>)>,
    ) {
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
                            if let Some((c, _)) =
                                ctx.local(slot).and_then(|t| carried_class(module, t))
                            {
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
                        Some(ExprKind::Builtin(b, _)) => {
                            format!("builtin {:?}", std::mem::discriminant(b))
                        }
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
            nested_reject(module, ty, false, &mut |c, why| {
                reject(c, format!("f{index}: {why}"))
            });
        }
    }
    // Record fields are published through `Instance.Fields`, and globals through generic
    // static slots, so neither may hold a container.
    for c in 0..classes {
        for &ty in &module.class_fields[c] {
            nested_reject(module, ty, true, &mut |cc, why| {
                reject(cc, format!("class {c} field: {why}"))
            });
        }
    }
    for &ty in &module.globals {
        nested_reject(module, ty, true, &mut |c, why| {
            reject(c, format!("global: {why}"))
        });
    }
    if std::env::var_os("IMRE_FLAT_STATS").is_some_and(|v| !v.is_empty() && v != "0") {
        for c in 0..classes {
            let name = module
                .class_metadata
                .get(c)
                .map_or("?", |m| m.qualified_name.as_str());
            match &reasons[c] {
                None if !seen[c] => eprintln!("imre flat: class {c} {name}: no lists"),
                None if typed[c] => eprintln!("imre flat: class {c} {name}: typed list"),
                None => eprintln!("imre flat: class {c} {name}: not a record class"),
                Some(why) => eprintln!("imre flat: class {c} {name}: generic list ({why})"),
            }
        }
    }
    // A class whose lists never appear needs no container.
    typed.iter().zip(&seen).map(|(&t, &s)| t && s).collect()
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

/// Record classes that become CLR value types (`struct`), indexed by class id.
///
/// A struct copy is indistinguishable from a shared reference when no field of `C` is
/// ever written after construction and no operation can observe identity. So `C` must
/// already have a typed list, be built only through one field-storing initializer (lowered
/// to direct field stores, never called), never have a field written elsewhere, and its
/// values may only be read through fields, stored in typed lists, or moved between slots
/// of exactly type `C`: never compared, hashed, printed, tested for truth, boxed into an
/// `object`, optional, tuple, dict or field, or passed to or returned from an export.
/// Private functions return them by value, or through the typed out-result protocol when
/// they can raise; such functions get no speculative Int64 clone.
pub(super) fn struct_classes(module: &Module, typed_list: &[bool], public: &[bool]) -> Vec<bool> {
    let classes = module.class_fields.len();
    let mut ok: Vec<bool> = (0..classes)
        .map(|c| typed_list.get(c).copied().unwrap_or(false))
        .collect();
    let mut reasons: Vec<Option<String>> = vec![None; classes];
    let mut reject = |ok: &mut Vec<bool>, c: usize, why: String| {
        if ok.get(c).copied().unwrap_or(false) {
            ok[c] = false;
            reasons[c] = Some(why);
        }
    };
    let functions: Vec<&Function> = module.functions.iter().chain([&module.entry]).collect();
    // The one initializer per class, which must store each parameter into its field.
    let mut initializer: Vec<Option<usize>> = vec![None; classes];
    for function in &functions {
        ir::walk_expressions(&function.body, &mut |e| {
            if let (
                Type::Class(c),
                ExprKind::Construct {
                    initializer: init,
                    args,
                },
            ) = (e.ty, &e.kind)
                && c < classes
            {
                match initializer[c] {
                    None if field_initializer(module, c, *init, args) => {
                        initializer[c] = Some(*init)
                    }
                    Some(prev) if prev == *init && field_initializer(module, c, *init, args) => {}
                    _ => reject(&mut ok, c, "constructor shape".to_owned()),
                }
            }
        });
    }
    let inits: HashSet<usize> = initializer.iter().flatten().copied().collect();
    for (index, &function) in functions.iter().enumerate() {
        let is_public = public.get(index).copied().unwrap_or(true);
        if let Type::Class(c) = function.returns
            && is_public
        {
            reject(&mut ok, c, format!("f{index}: public return"));
        }
        if is_public {
            for &slot in &function.params {
                if let Some(Type::Class(c)) = function.locals.get(slot) {
                    reject(&mut ok, *c, format!("f{index}: public parameter"));
                }
            }
        }
        // A local that is never read cannot expose a value; every producer of a `C` value
        // is itself checked below, so `C` can only reach a read local through it.
        let mut read = vec![false; function.locals.len()];
        ir::walk_expressions(&function.body, &mut |e| {
            if let ExprKind::Local(slot) = e.kind
                && let Some(flag) = read.get_mut(slot)
            {
                *flag = true;
            }
        });
        for (slot, &ty) in function.locals.iter().enumerate() {
            if !read[slot] && !function.params.contains(&slot) {
                continue;
            }
            nested_class_reject(module, ty, &mut |c| {
                reject(
                    &mut ok,
                    c,
                    format!("f{index}: local {slot} type {ty:?} holds it"),
                )
            });
        }
        if inits.contains(&index) {
            // Never called: `Construct` stores the fields directly.
            continue;
        }
        let ctx = Ctx { module, function };
        let mut slots: Vec<(&Expr, Option<Type>)> = Vec::new();
        ir::walk_nodes(&function.body, &mut |node, parent| match node {
            Node::Statement(statement) => match statement {
                Statement::Assign(slot, e) => slots.push((e, ctx.local(*slot))),
                Statement::Return(e) => slots.push((e, Some(function.returns))),
                Statement::Expr(e) => slots.push((e, None)),
                Statement::SetField(object, ..) | Statement::AugmentField(object, ..) => {
                    if let Type::Class(c) = object.ty {
                        reject(&mut ok, c, format!("f{index}: field written"));
                    }
                }
                Statement::Move(a, b) => {
                    if let (Some(ta), Some(tb)) = (ctx.local(*a), ctx.local(*b))
                        && ta != tb
                    {
                        for t in [ta, tb] {
                            if let Type::Class(c) = t {
                                reject(&mut ok, c, format!("f{index}: move between types"));
                            }
                        }
                    }
                }
                Statement::IterNext { key, value, .. } => {
                    for slot in [Some(*key), *value].into_iter().flatten() {
                        if let Some(Type::Class(c)) = ctx.local(slot) {
                            reject(&mut ok, c, format!("f{index}: iteration target"));
                        }
                    }
                }
                _ => {}
            },
            Node::Expression(expression) => {
                match &expression.kind {
                    ExprKind::Call(callee, _)
                    | ExprKind::Callable {
                        function: callee, ..
                    } if inits.contains(callee) => {
                        for (c, init) in initializer.iter().enumerate() {
                            if *init == Some(*callee) {
                                reject(&mut ok, c, format!("f{index}: initializer called"));
                            }
                        }
                    }
                    _ => {}
                }
                let Type::Class(c) = expression.ty else {
                    return;
                };
                let allowed = match parent {
                    Some(p) => match &p.kind {
                        ExprKind::Field(object, _) => std::ptr::eq(&**object, expression),
                        ExprKind::Conditional(cond, ..) => {
                            !std::ptr::eq(&**cond, expression) && p.ty == expression.ty
                        }
                        ExprKind::Unary(..) | ExprKind::Callable { .. } => false,
                        ExprKind::Call(callee, _) if inits.contains(callee) => false,
                        ExprKind::Builtin(Builtin::Append, args) => {
                            args.get(1).is_some_and(|a| std::ptr::eq(a, expression))
                                && args.first().and_then(|l| module.types.element(l.ty))
                                    == Some(expression.ty)
                        }
                        ExprKind::Builtin(..) => false,
                        _ => ctx.allowed_under(p, expression),
                    },
                    None => slots
                        .iter()
                        .rev()
                        .find(|(e, _)| std::ptr::eq(*e, expression))
                        .is_some_and(|(_, slot)| slot.is_none_or(|t| t == expression.ty)),
                };
                if !allowed {
                    let site = match parent.map(|p| &p.kind) {
                        Some(ExprKind::Builtin(b, _)) => {
                            format!("builtin {:?}", std::mem::discriminant(b))
                        }
                        Some(other) => format!("operand of {:?}", std::mem::discriminant(other)),
                        None => "statement operand".to_owned(),
                    };
                    reject(&mut ok, c, format!("f{index}: {site}"));
                }
            }
        });
    }
    for c in 0..classes {
        for &ty in &module.class_fields[c] {
            if let Type::Class(cc) = ty {
                reject(&mut ok, cc, format!("field of class {c}"));
            }
            nested_class_reject(module, ty, &mut |cc| {
                reject(&mut ok, cc, format!("nested in a field of class {c}"))
            });
        }
    }
    for &ty in &module.globals {
        if let Type::Class(c) = ty {
            reject(&mut ok, c, "global".to_owned());
        }
        nested_class_reject(module, ty, &mut |c| {
            reject(&mut ok, c, "nested in a global".to_owned())
        });
    }
    for c in 0..classes {
        if initializer[c].is_none() {
            reject(&mut ok, c, "never constructed".to_owned());
        }
        if module
            .class_metadata
            .get(c)
            .is_none_or(|m| m.fields.is_empty())
        {
            reject(&mut ok, c, "no fields".to_owned());
        }
    }
    if std::env::var_os("IMRE_FLAT_STATS").is_some_and(|v| !v.is_empty() && v != "0") {
        for c in 0..classes {
            let name = module
                .class_metadata
                .get(c)
                .map_or("?", |m| m.qualified_name.as_str());
            match &reasons[c] {
                None if ok[c] => eprintln!("imre flat: class {c} {name}: struct"),
                None => {}
                Some(why) => eprintln!("imre flat: class {c} {name}: reference ({why})"),
            }
        }
    }
    ok
}

/// `initializer(self, p0, .., pn)` whose body stores `p_k` into field `k`, in order, called
/// with source-ordered arguments.
fn field_initializer(
    module: &Module,
    class: usize,
    initializer: usize,
    args: &ir::CallArgs,
) -> bool {
    let Some(function) = module.functions.get(initializer) else {
        return false;
    };
    let Some((receiver, params)) = function.params.split_first() else {
        return false;
    };
    let fields = &module.class_fields[class];
    let stores: Vec<&Statement> = function.body.iter().collect();
    let (stores, tail) = stores.split_at(stores.len().min(fields.len()));
    if fields.is_empty()
        || params.len() != fields.len()
        || stores.len() != fields.len()
        || args.order.iter().copied().ne(0..fields.len())
        || !tail
            .iter()
            .all(|s| matches!(s, Statement::Return(e) if matches!(e.kind, ExprKind::None)))
    {
        return false;
    }
    stores
        .iter()
        .zip(fields)
        .enumerate()
        .all(|(k, (statement, &ty))| {
            matches!(statement, Statement::SetField(object, index, value)
            if *index == k
                && value.ty == ty
                && args.values[k].ty == ty
                && function.locals.get(params[k]) == Some(&ty)
                && matches!(object.kind, ExprKind::Local(slot) if slot == *receiver)
                && matches!(value.kind, ExprKind::Local(slot) if slot == params[k]))
        })
}

/// Reports every class held inside `ty` other than as `ty` itself or as the element
/// of (outer) lists of it.
fn nested_class_reject(module: &Module, ty: Type, reject: &mut impl FnMut(usize)) {
    let mut ty = ty;
    while let Type::List(_) = ty {
        match module.types.element(ty) {
            Some(inner) => ty = inner,
            None => return,
        }
    }
    if matches!(ty, Type::Class(_)) {
        return;
    }
    let mut seen = HashSet::new();
    find_class(module, ty, &mut seen, reject);
}

fn find_class(module: &Module, ty: Type, seen: &mut HashSet<Type>, reject: &mut impl FnMut(usize)) {
    if !seen.insert(ty) {
        return;
    }
    if let Type::Class(c) = ty {
        reject(c);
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
        find_class(module, t, seen, reject);
    }
}

/// Locals of a value-type record that can be `ref C` into a typed list's array: every write
/// is an element read of a typed `list[C]` or a move from another such local, and the local
/// is not a parameter. Reading through the reference is sound without alias analysis because
/// struct records are never written and typed-list elements are never overwritten (no item
/// assignment reaches a typed list): a reference into an array that a later `append`
/// replaced still reads the same values, and keeps that array alive.
pub(super) fn element_ref_locals(
    module: &Module,
    function: &Function,
    is_struct: &dyn Fn(usize) -> bool,
) -> Vec<bool> {
    let mut candidate: Vec<bool> = function
        .locals
        .iter()
        .enumerate()
        .map(|(slot, ty)| {
            matches!(ty, Type::Class(c) if is_struct(*c)) && !function.params.contains(&slot)
        })
        .collect();
    let mut moves: Vec<(usize, usize)> = Vec::new();
    let mut assigned = vec![false; candidate.len()];
    ir::walk_nodes(&function.body, &mut |node, _| match node {
        Node::Statement(Statement::Assign(slot, e)) => {
            if let Some(flag) = assigned.get_mut(*slot) {
                *flag = true;
            }
            let read = match &e.kind {
                ExprKind::Builtin(
                    Builtin::SequenceGetInBounds
                    | Builtin::ListGetBoundedInBounds { .. }
                    | Builtin::ListGet(_)
                    | Builtin::ListGetBounded { .. },
                    args,
                ) => args
                    .first()
                    .is_some_and(|list| matches!(carried_class(module, list.ty), Some((_, true)))),
                _ => false,
            };
            if !read && let Some(flag) = candidate.get_mut(*slot) {
                *flag = false;
            }
        }
        Node::Statement(Statement::Move(to, from)) => moves.push((*to, *from)),
        Node::Statement(Statement::IterNext { key, value, .. }) => {
            for slot in [Some(*key), *value].into_iter().flatten() {
                if let Some(flag) = candidate.get_mut(slot) {
                    *flag = false;
                }
            }
        }
        Node::Expression(Expr {
            kind: ExprKind::Bind(slot, _),
            ..
        }) => {
            if let Some(flag) = candidate.get_mut(*slot) {
                *flag = false;
            }
        }
        _ => {}
    });
    // A move target stays a reference only if its source is one.
    loop {
        let mut changed = false;
        for &(to, from) in &moves {
            if candidate.get(to).copied().unwrap_or(false)
                && !candidate.get(from).copied().unwrap_or(false)
            {
                candidate[to] = false;
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    // A local never assigned (only cleared) gains nothing.
    for (slot, flag) in candidate.iter_mut().enumerate() {
        if !assigned[slot] && !moves.iter().any(|&(to, _)| to == slot) {
            *flag = false;
        }
    }
    candidate
}
