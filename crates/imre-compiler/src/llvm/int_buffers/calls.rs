//! Pass the caller's existing storage views through a short scalar helper.
//!
//! A list can cross this boundary without escaping only as the receiver of
//! indexed operations. No list parameter is rebound. A final unanalysed
//! call may resize its own arguments, so it must be terminal on every
//! enclosing path and cannot receive a selected parameter.
use super::{CallArgs, CallSite, Emitter, ExprKind, Function, Module, Statement, Type, Value, ir};
use std::collections::{BTreeMap, BTreeSet};

/// Callee ID to (position in the native parameter list, callee local).
pub(in crate::llvm) type Plans = BTreeMap<usize, Vec<(usize, usize)>>;

fn scalar_suite(body: &[Statement], tail: bool, writes: &mut BTreeSet<usize>) -> bool {
    body.iter().enumerate().all(|(i, st)| {
        let last = tail && i + 1 == body.len();
        match st {
            Statement::Assign(_, value) => value.ty == Type::Int && super::scalar(value),
            Statement::SetItem(_, list, index, value) => {
                let ExprKind::Local(slot) = list.kind else {
                    return false;
                };
                if list.ty != Type::ListInt
                    || index.ty != Type::Int
                    || value.ty != Type::Int
                    || !super::scalar(index)
                    || !super::scalar(value)
                {
                    return false;
                }
                writes.insert(slot);
                true
            }
            Statement::If(test, a, b) => {
                super::scalar(test)
                    && scalar_suite(a, last, writes)
                    && scalar_suite(b, last, writes)
            }
            Statement::Expr(value) if last => matches!(&value.kind,
                ExprKind::Call(_, args) if args.values.iter().all(|arg|
                    matches!(arg.kind, ExprKind::Local(_) | ExprKind::Int(_)))),
            Statement::Return(e) => matches!(e.kind, ExprKind::None),
            _ => false,
        }
    })
}

fn receivers(f: &Function) -> Option<Vec<(usize, usize)>> {
    if f.returns != Type::None
        || f.params.len() > 16
        || f.locals.len() > 32
        || !f.locals.contains(&Type::ListInt)
        || !f
            .locals
            .iter()
            .all(|&t| matches!(t, Type::Int | Type::ListInt))
    {
        return None;
    }
    let body = match f.body.split_last() {
        Some((Statement::Return(e), rest)) if matches!(e.kind, ExprKind::None) => rest,
        _ => &f.body[..],
    };
    let mut writes = BTreeSet::new();
    if !scalar_suite(body, true, &mut writes) || writes.is_empty() {
        return None;
    }
    // Count every use. Only a direct list receiver of a load or store
    // is safe. In particular, passing the same local to the tail call
    // invalidates this summary even if its formal type is also list[int].
    let mut uses = vec![0_isize; f.locals.len()];
    ir::walk_statements(body, &mut |s| {
        if let Statement::SetItem(_, e, _, _) = s
            && let ExprKind::Local(slot) = e.kind
        {
            uses[slot] -= 1;
        }
    });
    ir::walk_expressions(body, &mut |e| match &e.kind {
        ExprKind::Local(slot) => uses[*slot] += 1,
        ExprKind::Builtin(super::Builtin::ListGet(_), args) => {
            if let [list, _] = &args[..]
                && let ExprKind::Local(slot) = list.kind
            {
                uses[slot] -= 1;
            }
        }
        _ => {}
    });
    let selected: Vec<_> = f
        .params
        .iter()
        .copied()
        .enumerate()
        .filter(|&(_, slot)| writes.contains(&slot) && uses[slot] == 0)
        .collect();
    (selected.len() == writes.len()).then_some(selected)
}

pub(in crate::llvm) fn analyze(module: &Module) -> Plans {
    let candidates: Plans = module
        .functions
        .iter()
        .enumerate()
        .filter_map(|(i, f)| {
            if module.recursive_functions.contains(&i) {
                return None;
            }
            receivers(f).map(|slots| (i, slots))
        })
        .collect();
    if candidates.is_empty() {
        return candidates;
    }
    let mut chosen = Plans::new();
    for f in module.functions.iter().chain([&module.entry]) {
        if !f.locals.contains(&Type::ListInt) {
            continue;
        }
        let fixed = super::fixed_locals(f, &candidates);
        if !fixed.contains(&true) {
            continue;
        }
        ir::walk_expressions(&f.body, &mut |e| {
            if let ExprKind::Call(id,args) = &e.kind
                && let Some(plan)=candidates.get(id)
                && plan.iter().all(|&(i,_)| matches!(args.values[args.order[i]].kind,ExprKind::Local(s) if fixed[s])) {
                chosen.entry(*id).or_insert_with(||plan.clone());
            }
        });
    }
    chosen
}

impl Emitter<'_, '_> {
    /// The regular entry point still takes the original arguments. Its
    /// sibling receives one untagged data/length pair per borrowed view.
    pub(in crate::llvm) fn fixed_list_call(
        &mut self,
        id: usize,
        args: &CallArgs,
        inputs: &[&Value],
    ) -> Option<Value> {
        let plan = self.list_call_plans.get(&id)?;
        if self.output.current != self.output.function_owner(id) {
            return None;
        }
        let mut extra = Vec::with_capacity(plan.len() * 2);
        for &(position, _) in plan {
            let slot = self.fixed_int_buffer_slot(&args.values[args.order[position]])?;
            let (data, len) = self.int_buffers.get(&slot)?;
            // These two operands carry only their machine types. They
            // are never added to the Python ownership or range tables.
            extra.push(Value {
                operand: data.clone(),
                ty: Type::ListInt,
                small_integer: false,
            });
            extra.push(Value {
                operand: len.clone(),
                ty: Type::Int,
                small_integer: false,
            });
        }
        let mut all = inputs.to_vec();
        all.extend(extra.iter());
        let origin = args.site.fixed();
        self.warning_position(origin);
        let name = self.output.function_name(id);
        Some(self.call_with_effect(
            &format!("@{name}.views"),
            None,
            Type::None,
            &all,
            self.effects.may_raise(id),
            CallSite {
                origin,
                inline: false,
            },
        ))
    }
}

#[cfg(test)]
mod tests {
    use crate::{CompileOptions, compile};

    #[test]
    fn fresh_lists_forward_their_views_but_unproven_arguments_use_the_checked_entry() {
        let text = include_str!("../../../../../tests/fixtures/primitives/fixed_list_calls.py");
        for plain_native in [false, true] {
            let llvm = compile(
                text,
                &CompileOptions {
                    plain_native,
                    ..Default::default()
                },
            )
            .unwrap();
            let forwarded = "call i8 @fn_1.views(";
            assert_eq!(llvm.contains(forwarded), !plain_native);
            if plain_native {
                continue;
            }
            let body = |id| {
                llvm.split_once(&format!("define internal i8 @fn_{id}("))
                    .unwrap()
                    .1
                    .split_once("\n}")
                    .unwrap()
                    .0
            };
            assert!(body(1).contains(forwarded));
            assert!(body(2).contains(forwarded));
            assert!(body(3).contains("call i8 @fn_1("));
            assert!(!body(3).contains(forwarded));
            assert!(!llvm.contains("call i8 @fn_4.views("));
            let specialized = llvm
                .split_once("define internal i8 @fn_1.views(")
                .unwrap()
                .1
                .split_once("\n}")
                .unwrap()
                .0;
            assert!(
                specialized
                    .lines()
                    .next()
                    .unwrap()
                    .contains(" alwaysinline ")
            );
            assert!(!specialized.contains("call ptr @imre_list_update_view("));
            assert!(!specialized.contains("call i32 @imre_list_set("));
            assert!(specialized.contains("call void @imre_list_index_error("));
        }
    }

    #[test]
    fn large_update_helpers_keep_the_regular_inlining_heuristic() {
        let updates = "    xs[i] = xs[i] + i\n".repeat(32);
        let source = format!(
            "def change(xs: list[int], i: int) -> None:\n{updates}\ndef run(i: int) -> int:\n    values = [1] * (i + 1)\n    change(values, i)\n    return values[i]\nprint(run(1))\n"
        );
        let llvm = compile(&source, &CompileOptions::default()).unwrap();
        let header = llvm
            .lines()
            .find(|line| line.starts_with("define internal i8 @fn_0.views("))
            .expect("a fresh repeated list should forward a view");
        assert!(!header.contains("alwaysinline"));
    }

    #[test]
    fn reject_escaping_uses_rebinding_and_nonterminal_effects() {
        for middle in [
            "expose(xs)\n    xs[0] = 3",
            "xs[0] = 3\n    expose(xs)",
            "xs = [5]\n    xs[0] = 3",
            "xs[0] = 3\n    expose(other)\n    xs[0] = xs[0] + 1",
            "xs[0] = 3\n    if n:\n        expose(other)\n    xs[0] = 7",
        ] {
            let source = format!(
                "def expose(data: list[int]) -> None:\n    data.append(1)\n\ndef fill(xs: list[int], other: list[int], n: int) -> None:\n    {middle}\n\ndef use(n: int) -> int:\n    values = [0] * n\n    other = [0]\n    fill(values, other, n)\n    return values[0]\nprint(use(3))\n"
            );
            let llvm = compile(&source, &CompileOptions::default()).unwrap();
            assert!(!llvm.contains("@fn_1.views("), "{middle}");
        }
    }
}
