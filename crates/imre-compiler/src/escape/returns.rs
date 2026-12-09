//! Multi-value returns for tuple-returning functions whose callers unpack.
//!
//! A producer `F` whose every `return` is a tuple display gets a clone `F'`
//! that returns field 0 and publishes fields 1.. in per-field *return slots*
//! (fresh module globals). A call site `t = F(args)` becomes
//! `t = (F'(args), slot_1, ..., slot_n)`: a tuple display that the existing
//! tuple scalarizer can split whenever `t`'s identity never escapes.
//!
//! Soundness:
//! - `F'` evaluates every returned element into a private temporary first, in
//!   source order, and only then writes the slots and returns. No call or
//!   user code runs between the slot writes and the caller's slot reads: the
//!   tuple display reads them immediately after `F'` returns. Recursive and
//!   reentrant activations therefore cannot observe another activation's slots.
//! - Returns inside `with` bodies or `try` statements with a `finally` suite
//!   are rejected, because exit code runs after the returned value is formed.
//! - Exceptions raised while forming the value never reach the slot writes and
//!   the caller never reads slots on an exceptional path.
//! - Fields are restricted to immutable value types without finalizers
//!   (int, bool, float, str, bytes): retaining the last value in a slot does not
//!   change any observable identity, mutation or finalization behaviour.
//! - The original `F` is kept unchanged for every other use (first-class
//!   references, call sites that are not plain local assignments).
//! - The module has no threads, so slots need no thread-local storage.

use crate::ir::{
    Builtin, ChildMut, Expr, ExprKind, Function, Module, Statement, Type, statement_children_mut,
};

pub(super) struct Clone {
    pub(super) id: usize,
    pub(super) first: Type,
    /// Return-slot globals for fields 1.. in order.
    pub(super) slots: Vec<usize>,
}

pub(super) struct Split {
    /// Indexed by original function id.
    pub(super) clones: Vec<Option<Clone>>,
}

fn value_type(ty: Type) -> bool {
    matches!(
        ty,
        Type::Int | Type::Bool | Type::Float | Type::Str | Type::Bytes
    )
}

/// The element vector of every `return`, or None when some return is not a
/// plain tuple display or sits under `with`/`finally` exit code.
fn returned_tuples<'a>(body: &'a [Statement], guarded: bool, out: &mut Vec<&'a [Expr]>) -> bool {
    for statement in body {
        let ok = match statement {
            Statement::Return(value) => match &value.kind {
                ExprKind::Tuple(elements) if !guarded => {
                    out.push(elements);
                    true
                }
                _ => false,
            },
            Statement::Scope { body, .. } => returned_tuples(body, guarded, out),
            Statement::If(_, yes, no) => {
                returned_tuples(yes, guarded, out) && returned_tuples(no, guarded, out)
            }
            Statement::While(_, body, orelse) => {
                returned_tuples(body, guarded, out) && returned_tuples(orelse, guarded, out)
            }
            Statement::For { body, orelse, .. } => {
                returned_tuples(body, guarded, out) && returned_tuples(orelse, guarded, out)
            }
            Statement::ContainerFor(input) => returned_tuples(&input.body, guarded, out),
            Statement::Match(_, cases) => cases
                .iter()
                .all(|case| returned_tuples(&case.body, guarded, out)),
            Statement::With { binding, body, .. } => {
                binding
                    .as_ref()
                    .is_none_or(|binding| returned_tuples(&binding.body, true, out))
                    && returned_tuples(body, true, out)
            }
            Statement::Try {
                body,
                handlers,
                orelse,
                finalbody,
            } => {
                let inner = guarded || !finalbody.is_empty();
                returned_tuples(body, inner, out)
                    && handlers
                        .iter()
                        .all(|handler| returned_tuples(&handler.body, inner, out))
                    && returned_tuples(orelse, inner, out)
                    && returned_tuples(finalbody, true, out)
            }
            _ => true,
        };
        if !ok {
            return false;
        }
    }
    true
}

fn producer_fields(function: &Function) -> Option<Vec<Type>> {
    if !matches!(function.returns, Type::Tuple(_)) {
        return None;
    }
    let mut returns = Vec::new();
    if !returned_tuples(&function.body, false, &mut returns) || returns.is_empty() {
        return None;
    }
    let fields = returns[0].iter().map(|e| e.ty).collect::<Vec<_>>();
    if fields.len() < 2
        || !fields.iter().copied().all(value_type)
        || returns
            .iter()
            .any(|elements| elements.iter().map(|e| e.ty).ne(fields.iter().copied()))
    {
        return None;
    }
    Some(fields)
}

/// Does any plain `local = F(...)` call site exist for this function?
fn has_unpacking_site(module: &Module, id: usize) -> bool {
    let mut found = false;
    for function in module.functions.iter().chain([&module.entry]) {
        crate::ir::walk_statements(&function.body, &mut |statement| {
            if let Statement::Assign(slot, value) = statement
                && !function.params.contains(slot)
                && let ExprKind::Call(callee, _) = &value.without_location().kind
                && *callee == id
            {
                found = true;
            }
        });
    }
    found
}

fn rewrite_returns(body: &mut Vec<Statement>, locals: &mut Vec<Type>, slots: &[usize]) {
    for statement in body.iter_mut() {
        if let Statement::Return(value) = statement {
            let ExprKind::Tuple(elements) = std::mem::replace(&mut value.kind, ExprKind::None)
            else {
                unreachable!("checked tuple return");
            };
            let mut staged = Vec::new();
            let mut temps = Vec::new();
            for element in elements {
                let slot = locals.len();
                locals.push(element.ty);
                temps.push(slot);
                staged.push(Statement::Assign(slot, element));
            }
            for (&global, &temp) in slots.iter().zip(&temps[1..]) {
                staged.push(Statement::Expr(Expr {
                    ty: Type::None,
                    kind: ExprKind::Builtin(
                        Builtin::GlobalSet(global),
                        vec![Expr::local(temp, locals[temp])],
                    ),
                }));
            }
            staged.push(Statement::Return(Expr::local(temps[0], locals[temps[0]])));
            *statement = Statement::Scope {
                body: staged,
                clear: temps,
            };
            continue;
        }
        statement_children_mut(statement, |child| {
            if let ChildMut::Suite(body) = child {
                rewrite_returns(body, locals, slots);
            }
        });
    }
}

/// Create return-slot clones. Call sites are rewritten by [`rewrite_sites`].
pub(super) fn split(module: &mut Module) -> Split {
    let count = module.functions.len();
    let mut clones = (0..count).map(|_| None).collect::<Vec<Option<Clone>>>();
    for id in 0..count {
        // Synthetic frames and recursion are both fine; generators never have
        // a tuple return type. Source frames keep their traceback identity in F'.
        let Some(fields) = producer_fields(&module.functions[id]) else {
            continue;
        };
        if !has_unpacking_site(module, id) {
            continue;
        }
        let slots = fields[1..]
            .iter()
            .map(|&ty| {
                module.globals.push(ty);
                module.globals.len() - 1
            })
            .collect::<Vec<_>>();
        let mut clone = module.functions[id].clone();
        clone.returns = fields[0];
        rewrite_returns(&mut clone.body, &mut clone.locals, &slots);
        let clone_id = module.functions.len();
        module.functions.push(clone);
        // Frames are empty or one per function followed by the entry frame.
        if !module.source_frames.is_empty() {
            let frame = match &module.source_frames[id] {
                None => None,
                Some(crate::ir::SourceFrame::Depth) => Some(crate::ir::SourceFrame::Depth),
                Some(crate::ir::SourceFrame::Module(name)) => {
                    Some(crate::ir::SourceFrame::Module(name.clone()))
                }
            };
            module.source_frames.insert(clone_id, frame);
        }
        if module.recursive_functions.contains(&id) {
            module.recursive_functions.insert(clone_id);
        }
        clones[id] = Some(Clone {
            id: clone_id,
            first: fields[0],
            slots,
        });
    }
    Split { clones }
}

/// Rewrite `local = F(args)` into `local = (F'(args), slot_1, ...)`.
/// Returns the rewritten (function index or None for entry, local) pairs.
pub(super) fn rewrite_sites(module: &mut Module, split: &Split) -> Vec<(Option<usize>, usize)> {
    let mut sites = Vec::new();
    let globals = module.globals.clone();
    let count = module.functions.len();
    for index in 0..=count {
        let function = if index == count {
            &mut module.entry
        } else {
            &mut module.functions[index]
        };
        let params = function.params.clone();
        let owner = (index != count).then_some(index);
        crate::ir::rewrite_statements(&mut function.body, &mut |statement| {
            let Statement::Assign(slot, value) = statement else {
                return;
            };
            if params.contains(slot) {
                return;
            }
            let ExprKind::Call(callee, _) = &value.without_location().kind else {
                return;
            };
            let Some(clone) = split.clones.get(*callee).and_then(Option::as_ref) else {
                return;
            };
            let tuple_ty = value.ty;
            let mut call = std::mem::replace(value, Expr::local(0, Type::None));
            retarget(&mut call, clone.id, clone.first);
            let mut elements = vec![call];
            elements.extend(clone.slots.iter().map(|&global| Expr {
                ty: globals[global],
                kind: ExprKind::Builtin(Builtin::GlobalGet(global), Vec::new()),
            }));
            *value = Expr {
                ty: tuple_ty,
                kind: ExprKind::Tuple(elements),
            };
            sites.push((owner, *slot));
        });
    }
    sites
}

/// Point the (possibly location-wrapped) call at the clone and retype it and
/// its wrappers to the clone's scalar return type.
fn retarget(expression: &mut Expr, clone: usize, ty: Type) {
    expression.ty = ty;
    match &mut expression.kind {
        ExprKind::Call(callee, _) => *callee = clone,
        ExprKind::Builtin(Builtin::RegisteredLocation(..), args) => {
            let [inner] = args.as_mut_slice() else {
                unreachable!("location wrappers have one operand")
            };
            retarget(inner, clone, ty);
        }
        _ => unreachable!("call site"),
    }
}
