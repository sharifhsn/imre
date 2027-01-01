//! Speculative Int64 and direct `PyIntList.small` (`long[]`) specialization.
//!
//! For eligible functions whose integer parameters/locals or `list[int]` values
//! benefit from unboxed `i64` execution, we emit a separate speculative `I64`
//! clone (`__imre_spec_{i}`) alongside a cold fallback (`__imre_slow_{i}`), and
//! turn the original method entry into a tiny guard-and-dispatch wrapper.
//!
//! Soundness invariant:
//! - Every `ir::Type::Int` local and parameter in `__imre_spec_{i}` is native `I64`.
//! - Every `ir::Type::ListInt` value in `__imre_spec_{i}` is guaranteed to have
//!   `PyIntList.big == null`, so reads/writes/pops/appends operate directly on
//!   `PyIntList.small` (`long[]`) and `PyIntList.count` (`int32`).
//! - A function is ONLY eligible if NO deoptimization point (64-bit arithmetic
//!   overflow or reading an unchecked `PyInt`/`PyIntList`) can ever be reached
//!   after any observable side effect (mutation to an escaped object/parameter,
//!   global write, or I/O). Thus aborting via `Deopt` and running `__imre_slow_{i}`
//!   never duplicates any observable side effect and preserves 100% exact
//!   arbitrary-precision Python semantics.

use super::*;
use cilly::cilroot::CmpKind;
use std::num::NonZeroU8;

#[derive(Clone, Copy)]
pub(super) struct RuntimeFields {
    pub(super) py_int_small: Interned<FieldDesc>,
    pub(super) py_int_big: Interned<FieldDesc>,
    pub(super) py_int_list_small: Interned<FieldDesc>,
    pub(super) py_int_list_count: Interned<FieldDesc>,
    pub(super) long_array_ty: Type,
    pub(super) i64_interned: Interned<Type>,
    pub(super) u8_interned: Interned<Type>,
    pub(super) byte_array_ty: Type,
    pub(super) byte_array_interned: Interned<Type>,
    pub(super) deopt_sentinel: Interned<StaticFieldDesc>,
}

impl RuntimeFields {
    pub(super) fn new(
        asm: &mut Assembly,
        runtime: Interned<ClassRef>,
        py_int: Interned<ClassRef>,
        py_int_list: Interned<ClassRef>,
    ) -> Self {
        let i32_ty = Type::Int(cilly::Int::I32);
        let i64_interned = asm.alloc_type(I64);
        let long_array_ty = Type::PlatformArray {
            elem: i64_interned,
            dims: NonZeroU8::new(1).unwrap(),
        };
        let u8_interned = asm.alloc_type(Type::Int(cilly::Int::U8));
        let byte_array_ty = Type::PlatformArray {
            elem: u8_interned,
            dims: NonZeroU8::new(1).unwrap(),
        };
        let byte_array_interned = asm.alloc_type(byte_array_ty);
        let small_name = asm.alloc_string("small");
        let big_name = asm.alloc_string("big");
        let count_name = asm.alloc_string("count");
        let deopt_name = asm.alloc_string("DeoptSentinel");

        let py_int_small = asm.alloc_field(FieldDesc::new(py_int, small_name, I64));
        let py_int_big = asm.alloc_field(FieldDesc::new(py_int, big_name, OBJ));
        let py_int_list_small =
            asm.alloc_field(FieldDesc::new(py_int_list, small_name, long_array_ty));
        let py_int_list_count = asm.alloc_field(FieldDesc::new(py_int_list, count_name, i32_ty));
        let deopt_sentinel = asm.alloc_sfld(StaticFieldDesc::new(runtime, deopt_name, OBJ));

        Self {
            py_int_small,
            py_int_big,
            py_int_list_small,
            py_int_list_count,
            long_array_ty,
            i64_interned,
            u8_interned,
            byte_array_ty,
            byte_array_interned,
            deopt_sentinel,
        }
    }
}

#[derive(Clone)]
pub(super) struct SpecFunctionInfo {
    pub(super) spec_ref: Interned<MethodRef>,
    pub(super) slow_ref: Interned<MethodRef>,
    pub(super) spec_params: Vec<Type>,
    pub(super) spec_ret_val_ty: Type,
    pub(super) spec_method_ret: Type,
    pub(super) has_out_result: bool,
    pub(super) can_fail: bool,
    pub(super) has_deopt: bool,
    pub(super) returns_none: bool,
}

#[derive(Clone)]
pub(super) struct FuncEffects {
    pub(super) mutates_param: Vec<bool>,
    pub(super) escapes_param: Vec<bool>,
    pub(super) has_global_effect: bool,
}

pub(super) struct SpecAnalysis {
    pub(super) eligible: Vec<bool>,
    pub(super) has_deopt: Vec<bool>,
    pub(super) effects: Vec<FuncEffects>,
}

/// Analyze which functions can safely and profitably receive a speculative `I64` clone.
pub(super) fn analyze_spec_i64(
    module: &ir::Module,
    all_functions: &[&ir::Function],
    function_ranges: &[crate::ranges::RangeFacts<'_>],
    all_local_types: &[Vec<Type>],
    py_int: Interned<ClassRef>,
    excluded: &[bool],
) -> SpecAnalysis {
    let n = all_functions.len();
    let py_int_ty = Type::ClassRef(py_int);
    let effects = compute_func_effects(all_functions);
    let escaped_locals: Vec<Vec<bool>> = all_functions
        .iter()
        .map(|&f| compute_escaped_locals(f, &effects))
        .collect();

    let mut eligible = vec![false; n];
    let mut has_deopt = vec![false; n];

    // Initial structural & profitability filter (skip __module_entry at index module.functions.len()).
    for (i, &f) in all_functions.iter().enumerate() {
        if i == module.functions.len() {
            continue;
        }
        if has_finally_or_huge_literal(&f.body) || excluded.get(i).copied().unwrap_or(false) {
            continue;
        }
        if is_profitable(f, &all_local_types[i], py_int_ty) {
            eligible[i] = true;
        }
    }

    // Interprocedural fixed point: eliminate functions with any deopt after an
    // observable mutation, and propagate `has_deopt` through speculative calls.
    loop {
        let mut changed = false;
        for (i, &f) in all_functions.iter().enumerate() {
            if !eligible[i] {
                continue;
            }
            let mut checker = SoundnessChecker {
                f,
                ranges: &function_ranges[i],
                effects: &effects,
                escaped: &escaped_locals[i],
                eligible: &eligible,
                has_deopt: &has_deopt,
                seen_deopt: false,
                illegal: false,
            };
            let init = FlowState {
                alive: true,
                mutated: false,
            };
            let _ = checker.suite(&f.body, init, None);
            if checker.illegal {
                eligible[i] = false;
                has_deopt[i] = false;
                changed = true;
            } else if has_deopt[i] != checker.seen_deopt {
                has_deopt[i] = checker.seen_deopt;
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }

    SpecAnalysis {
        eligible,
        has_deopt,
        effects,
    }
}

fn has_finally_or_huge_literal(ss: &[S]) -> bool {
    let mut found = false;
    crate::ir::walk_statements(ss, &mut |stmt| {
        if let S::Try { finalbody, .. } = stmt
            && !finalbody.is_empty()
        {
            found = true;
        }
    });
    if found {
        return true;
    }
    crate::ir::walk_expressions(ss, &mut |expr| {
        if let E::Int(n) = &expr.kind
            && n.parse::<i64>().is_err()
        {
            found = true;
        }
    });
    found
}

fn is_profitable(f: &ir::Function, local_types: &[Type], py_int_ty: Type) -> bool {
    let has_py_int_local = local_types.contains(&py_int_ty);
    let has_int_list = f.locals.contains(&ir::Type::ListInt);
    if !has_py_int_local && !has_int_list {
        return false;
    }
    // Require actual integer or int-list work so trivial forwarding stubs aren't duplicated.
    let mut has_work = false;
    crate::ir::walk_statements(&f.body, &mut |stmt| match stmt {
        S::For { .. } | S::While(..) => has_work = true,
        S::SetItem(_, tbl, _, _) | S::AugmentItem(tbl, _, _, _) if tbl.ty == ir::Type::ListInt => {
            has_work = true;
        }
        _ => {}
    });
    if has_work {
        return true;
    }
    crate::ir::walk_expressions(&f.body, &mut |expr| match &expr.kind {
        E::Binary(_, a, b, ..) if a.ty == ir::Type::Int && b.ty == ir::Type::Int => has_work = true,
        E::Unary(ast::UnaryOp::USub, x) if x.ty == ir::Type::Int => has_work = true,
        E::Builtin(
            Builtin::Append
            | Builtin::Pop
            | Builtin::ListGet(_)
            | Builtin::ListGetBounded { .. }
            | Builtin::ListGetBoundedInBounds { .. }
            | Builtin::SequenceGetInBounds,
            args,
        ) if args.first().is_some_and(|a| a.ty == ir::Type::ListInt) => has_work = true,
        _ => {}
    });
    has_work
}

// ---------------------------------------------------------------------------
// Interprocedural effect & escape analysis
// ---------------------------------------------------------------------------

fn compute_func_effects(all_functions: &[&ir::Function]) -> Vec<FuncEffects> {
    let mut effects: Vec<FuncEffects> = all_functions
        .iter()
        .map(|f| FuncEffects {
            mutates_param: vec![false; f.params.len()],
            escapes_param: vec![false; f.params.len()],
            has_global_effect: false,
        })
        .collect();

    loop {
        let mut changed = false;
        for (i, &f) in all_functions.iter().enumerate() {
            // Track which locals can alias each parameter p (bitmask or Vec<Vec<bool>>).
            let pcount = f.params.len();
            let lcount = f.locals.len();
            let mut aliases = vec![vec![false; pcount]; lcount];
            for (p_idx, &slot) in f.params.iter().enumerate() {
                aliases[slot][p_idx] = true;
            }
            // Local alias propagation within f.
            loop {
                let mut a_changed = false;
                crate::ir::walk_statements(&f.body, &mut |stmt| match stmt {
                    S::Assign(dst, rhs) => {
                        let rhs_p = expr_param_aliases(rhs, &aliases, pcount);
                        for p in 0..pcount {
                            if rhs_p[p] && !aliases[*dst][p] {
                                aliases[*dst][p] = true;
                                a_changed = true;
                            }
                        }
                    }
                    S::Move(dst, src) => {
                        for p in 0..pcount {
                            if aliases[*src][p] && !aliases[*dst][p] {
                                aliases[*dst][p] = true;
                                a_changed = true;
                            }
                        }
                    }
                    _ => {}
                });
                crate::ir::walk_expressions(&f.body, &mut |expr| {
                    if let E::Bind(dst, rhs) = &expr.kind {
                        let rhs_p = expr_param_aliases(rhs, &aliases, pcount);
                        for p in 0..pcount {
                            if rhs_p[p] && !aliases[*dst][p] {
                                aliases[*dst][p] = true;
                                a_changed = true;
                            }
                        }
                    }
                });
                if !a_changed {
                    break;
                }
            }

            let mut mutates = effects[i].mutates_param.clone();
            let mut escapes = effects[i].escapes_param.clone();
            let mut global_eff = effects[i].has_global_effect;

            crate::ir::walk_statements(&f.body, &mut |stmt| match stmt {
                S::SetItem(_, table, _, value) => {
                    let t = expr_param_aliases(table, &aliases, pcount);
                    let v = expr_param_aliases(value, &aliases, pcount);
                    for p in 0..pcount {
                        if t[p] {
                            mutates[p] = true;
                        }
                        if v[p] && !is_primitive_ir_ty(value.ty) {
                            escapes[p] = true;
                        }
                    }
                }
                S::AugmentItem(table, _, _, _) => {
                    let t = expr_param_aliases(table, &aliases, pcount);
                    for p in 0..pcount {
                        if t[p] {
                            mutates[p] = true;
                        }
                    }
                }
                S::SetField(obj, _, value) => {
                    let o = expr_param_aliases(obj, &aliases, pcount);
                    let v = expr_param_aliases(value, &aliases, pcount);
                    for p in 0..pcount {
                        if o[p] {
                            mutates[p] = true;
                        }
                        if v[p] && !is_primitive_ir_ty(value.ty) {
                            escapes[p] = true;
                        }
                    }
                }
                S::AugmentField(obj, _, _, _) => {
                    let o = expr_param_aliases(obj, &aliases, pcount);
                    for p in 0..pcount {
                        if o[p] {
                            mutates[p] = true;
                        }
                    }
                }
                S::Return(value) => {
                    if !is_primitive_ir_ty(value.ty) {
                        let v = expr_param_aliases(value, &aliases, pcount);
                        for p in 0..pcount {
                            if v[p] {
                                escapes[p] = true;
                            }
                        }
                    }
                }
                _ => {}
            });

            crate::ir::walk_expressions(&f.body, &mut |expr| match &expr.kind {
                E::Builtin(b, args) => {
                    if builtin_has_global_effect(b) {
                        global_eff = true;
                    }
                    if matches!(b, Builtin::GlobalSet(_)) && !args.is_empty() {
                        let v = expr_param_aliases(&args[0], &aliases, pcount);
                        for p in 0..pcount {
                            if v[p] {
                                escapes[p] = true;
                            }
                        }
                    }
                    if builtin_mutates_arg0(b) && !args.is_empty() {
                        let t = expr_param_aliases(&args[0], &aliases, pcount);
                        for p in 0..pcount {
                            if t[p] {
                                mutates[p] = true;
                            }
                        }
                        for arg in &args[1..] {
                            if !is_primitive_ir_ty(arg.ty) {
                                let v = expr_param_aliases(arg, &aliases, pcount);
                                for p in 0..pcount {
                                    if v[p] {
                                        escapes[p] = true;
                                    }
                                }
                            }
                        }
                    }
                }
                E::List(xs) | E::Tuple(xs) | E::Set { values: xs, .. } => {
                    for x in xs {
                        if !is_primitive_ir_ty(x.ty) {
                            let v = expr_param_aliases(x, &aliases, pcount);
                            for p in 0..pcount {
                                if v[p] {
                                    escapes[p] = true;
                                }
                            }
                        }
                    }
                }
                E::Dict(entries) => {
                    for e in entries {
                        if !is_primitive_ir_ty(e.value.ty) {
                            let v = expr_param_aliases(&e.value, &aliases, pcount);
                            for p in 0..pcount {
                                if v[p] {
                                    escapes[p] = true;
                                }
                            }
                        }
                    }
                }
                E::Call(callee, args) => {
                    if let Some(ce) = effects.get(*callee) {
                        if ce.has_global_effect {
                            global_eff = true;
                        }
                        for (param_idx, &val_idx) in args.order.iter().enumerate() {
                            if let Some(arg) = args.values.get(val_idx) {
                                let a = expr_param_aliases(arg, &aliases, pcount);
                                let c_mut =
                                    ce.mutates_param.get(param_idx).copied().unwrap_or(true);
                                let c_esc =
                                    ce.escapes_param.get(param_idx).copied().unwrap_or(true);
                                for p in 0..pcount {
                                    if a[p] {
                                        if c_mut {
                                            mutates[p] = true;
                                        }
                                        if c_esc {
                                            escapes[p] = true;
                                        }
                                    }
                                }
                            }
                        }
                    } else {
                        global_eff = true;
                    }
                }
                E::Construct { initializer, args } => {
                    if let Some(ce) = effects.get(*initializer) {
                        if ce.has_global_effect {
                            global_eff = true;
                        }
                        // Note: param 0 of initializer is `self`, so args map to param_idx + 1.
                        for (param_idx, &val_idx) in args.order.iter().enumerate() {
                            if let Some(arg) = args.values.get(val_idx) {
                                let a = expr_param_aliases(arg, &aliases, pcount);
                                let c_mut =
                                    ce.mutates_param.get(param_idx + 1).copied().unwrap_or(true);
                                let c_esc =
                                    ce.escapes_param.get(param_idx + 1).copied().unwrap_or(true);
                                for p in 0..pcount {
                                    if a[p] {
                                        if c_mut {
                                            mutates[p] = true;
                                        }
                                        if c_esc {
                                            escapes[p] = true;
                                        }
                                    }
                                }
                            }
                        }
                    } else {
                        global_eff = true;
                    }
                }
                _ => {}
            });

            if mutates != effects[i].mutates_param
                || escapes != effects[i].escapes_param
                || global_eff != effects[i].has_global_effect
            {
                effects[i].mutates_param = mutates;
                effects[i].escapes_param = escapes;
                effects[i].has_global_effect = global_eff;
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    effects
}

fn expr_param_aliases(expr: &Expr, aliases: &[Vec<bool>], pcount: usize) -> Vec<bool> {
    let mut out = vec![false; pcount];
    match &expr.kind {
        E::Local(slot) => {
            if let Some(a) = aliases.get(*slot) {
                out.copy_from_slice(a);
            }
        }
        E::Present(x) | E::Unwrap(x) | E::Bind(_, x) => {
            return expr_param_aliases(x, aliases, pcount);
        }
        E::Scope { value, .. } => return expr_param_aliases(value, aliases, pcount),
        E::Conditional(_, a, b) => {
            let va = expr_param_aliases(a, aliases, pcount);
            let vb = expr_param_aliases(b, aliases, pcount);
            for p in 0..pcount {
                out[p] = va[p] || vb[p];
            }
        }
        E::Boolean(_, xs) => {
            for x in xs {
                let vx = expr_param_aliases(x, aliases, pcount);
                for p in 0..pcount {
                    out[p] |= vx[p];
                }
            }
        }
        E::BooleanValue(_, l, r, _) => {
            let vl = expr_param_aliases(l, aliases, pcount);
            let vr = expr_param_aliases(r, aliases, pcount);
            for p in 0..pcount {
                out[p] = vl[p] || vr[p];
            }
        }
        _ => {}
    }
    out
}

fn is_primitive_ir_ty(ty: ir::Type) -> bool {
    matches!(
        ty,
        ir::Type::Int | ir::Type::Bool | ir::Type::Str | ir::Type::Bytes | ir::Type::None
    )
}

pub(super) fn builtin_has_global_effect_pub(b: &Builtin) -> bool {
    builtin_has_global_effect(b)
}

fn builtin_has_global_effect(b: &Builtin) -> bool {
    matches!(
        b,
        Builtin::GlobalSet(_)
            | Builtin::Print
            | Builtin::Input
            | Builtin::TextOpen(_)
            | Builtin::TextEnter
            | Builtin::FileIterCheck
            | Builtin::TextRead
            | Builtin::TextWrite
            | Builtin::TextFlush
            | Builtin::TextClose
            | Builtin::BinaryOpen(_)
            | Builtin::BinaryRead
            | Builtin::BinaryWrite
    )
}

fn builtin_mutates_arg0(b: &Builtin) -> bool {
    matches!(
        b,
        Builtin::Append
            | Builtin::Pop
            | Builtin::ListExtendSnapshot
            | Builtin::ByteArrayAppend
            | Builtin::ByteArrayExtend { .. }
            | Builtin::ByteArrayReverse
            | Builtin::DictSetDefault
            | Builtin::DictClear
            | Builtin::DictUpdate
            | Builtin::DictPop
            | Builtin::SetAdd
            | Builtin::SetDiscard
            | Builtin::SetClear
    )
}

fn compute_escaped_locals(f: &ir::Function, effects: &[FuncEffects]) -> Vec<bool> {
    let mut escaped = vec![false; f.locals.len()];
    for &p in &f.params {
        escaped[p] = true;
    }
    loop {
        let mut changed = false;
        crate::ir::walk_statements(&f.body, &mut |stmt| match stmt {
            S::Assign(dst, rhs) => {
                if !escaped[*dst] && expr_may_alias_escaped(rhs, &escaped) {
                    escaped[*dst] = true;
                    changed = true;
                }
            }
            S::Move(dst, src) => {
                if !escaped[*dst] && escaped[*src] {
                    escaped[*dst] = true;
                    changed = true;
                }
            }
            S::IterNext {
                kind, key, value, ..
            } => {
                if !matches!(
                    kind,
                    ir::IterNextKind::Utf8Byte
                        | ir::IterNextKind::CodePoint
                        | ir::IterNextKind::String
                ) {
                    if !escaped[*key] {
                        escaped[*key] = true;
                        changed = true;
                    }
                    if let Some(v) = value
                        && !escaped[*v]
                    {
                        escaped[*v] = true;
                        changed = true;
                    }
                }
            }
            S::SetItem(_, table, _, val) => {
                if expr_may_alias_escaped(table, &escaped)
                    && !is_primitive_ir_ty(val.ty)
                    && mark_expr_locals_escaped(val, &mut escaped)
                {
                    changed = true;
                }
            }
            S::SetField(obj, _, val) => {
                if expr_may_alias_escaped(obj, &escaped)
                    && !is_primitive_ir_ty(val.ty)
                    && mark_expr_locals_escaped(val, &mut escaped)
                {
                    changed = true;
                }
            }
            _ => {}
        });
        crate::ir::walk_expressions(&f.body, &mut |expr| match &expr.kind {
            E::Bind(dst, rhs) => {
                if !escaped[*dst] && expr_may_alias_escaped(rhs, &escaped) {
                    escaped[*dst] = true;
                    changed = true;
                }
            }
            E::Builtin(Builtin::GlobalSet(_), args) => {
                if let Some(a0) = args.first()
                    && mark_expr_locals_escaped(a0, &mut escaped)
                {
                    changed = true;
                }
            }
            E::Builtin(b, args) if builtin_mutates_arg0(b) => {
                if let Some(a0) = args.first()
                    && expr_may_alias_escaped(a0, &escaped)
                {
                    for arg in &args[1..] {
                        if !is_primitive_ir_ty(arg.ty)
                            && mark_expr_locals_escaped(arg, &mut escaped)
                        {
                            changed = true;
                        }
                    }
                }
            }
            E::List(xs) | E::Tuple(xs) | E::Set { values: xs, .. } => {
                for x in xs {
                    if !is_primitive_ir_ty(x.ty) && mark_expr_locals_escaped(x, &mut escaped) {
                        changed = true;
                    }
                }
            }
            E::Dict(entries) => {
                for e in entries {
                    if !is_primitive_ir_ty(e.value.ty)
                        && mark_expr_locals_escaped(&e.value, &mut escaped)
                    {
                        changed = true;
                    }
                }
            }
            E::Call(callee, args) => {
                for (param_idx, &val_idx) in args.order.iter().enumerate() {
                    let escapes_param = effects
                        .get(*callee)
                        .and_then(|ce| ce.escapes_param.get(param_idx).copied())
                        .unwrap_or(true);
                    if escapes_param
                        && let Some(arg) = args.values.get(val_idx)
                        && !is_primitive_ir_ty(arg.ty)
                        && mark_expr_locals_escaped(arg, &mut escaped)
                    {
                        changed = true;
                    }
                }
            }
            E::Construct { initializer, args } => {
                for (param_idx, &val_idx) in args.order.iter().enumerate() {
                    let escapes_param = effects
                        .get(*initializer)
                        .and_then(|ce| ce.escapes_param.get(param_idx + 1).copied())
                        .unwrap_or(true);
                    if escapes_param
                        && let Some(arg) = args.values.get(val_idx)
                        && !is_primitive_ir_ty(arg.ty)
                        && mark_expr_locals_escaped(arg, &mut escaped)
                    {
                        changed = true;
                    }
                }
            }
            _ => {}
        });
        if !changed {
            break;
        }
    }
    escaped
}

fn expr_may_alias_escaped(expr: &Expr, escaped: &[bool]) -> bool {
    match &expr.kind {
        E::Int(_)
        | E::Float(_)
        | E::Bool(_)
        | E::Str(_)
        | E::Bytes(_)
        | E::None
        | E::Absent(_)
        | E::List(_)
        | E::Tuple(_)
        | E::Dict(_)
        | E::Set { .. }
        | E::Exception { .. }
        | E::Construct { .. } => false,
        E::Local(slot) => escaped.get(*slot).copied().unwrap_or(true),
        E::Present(x) | E::Unwrap(x) | E::Bind(_, x) => expr_may_alias_escaped(x, escaped),
        E::Scope { value, .. } => expr_may_alias_escaped(value, escaped),
        E::Conditional(_, a, b) => {
            expr_may_alias_escaped(a, escaped) || expr_may_alias_escaped(b, escaped)
        }
        E::Boolean(_, xs) => xs.iter().any(|x| expr_may_alias_escaped(x, escaped)),
        E::BooleanValue(_, l, r, _) => {
            expr_may_alias_escaped(l, escaped) || expr_may_alias_escaped(r, escaped)
        }
        E::Unary(_, _) | E::Compare(_, _) => false,
        E::Binary(ir::Binary::Multiply, a, b, ..)
            if (a.ty == ir::Type::ListInt && b.ty == ir::Type::Int)
                || (a.ty == ir::Type::Int && b.ty == ir::Type::ListInt) =>
        {
            false
        }
        E::Binary(_, _, _, ..) => !is_primitive_ir_ty(expr.ty),
        E::Builtin(b, _) => !matches!(
            b,
            Builtin::Repeat
                | Builtin::ListExtendBuffer
                | Builtin::ByteArrayNew
                | Builtin::StringIntList(_)
                | Builtin::DictGatherStrInt
                | Builtin::DictGatherBytesInt
                | Builtin::Slice
                | Builtin::Split
                | Builtin::SplitLines
                | Builtin::Encode
                | Builtin::Decode
                | Builtin::Bytes
                | Builtin::Str(_)
                | Builtin::FormatField(_)
                | Builtin::FormatJoin
                | Builtin::Len
                | Builtin::Bool
                | Builtin::IsNone
                | Builtin::IsInstance(_)
                | Builtin::Int(_)
                | Builtin::IntBounded { .. }
                | Builtin::TryDigitSums(_)
                | Builtin::SplitTextLen
                | Builtin::DictCopy
                | Builtin::KeySet
                | Builtin::KeyUnion
                | Builtin::KeyIntersection
                | Builtin::KeyDifference
                | Builtin::DictIter(_)
                | Builtin::SetIter
                | Builtin::StringIter
                | Builtin::ListExtendUnhinted
                | Builtin::RStrip
                | Builtin::Text(_)
        ),
        _ => true,
    }
}

fn mark_expr_locals_escaped(expr: &Expr, escaped: &mut [bool]) -> bool {
    let mut changed = false;
    match &expr.kind {
        E::Local(slot) => {
            if let Some(flag) = escaped.get_mut(*slot)
                && !*flag
            {
                *flag = true;
                changed = true;
            }
        }
        E::Present(x) | E::Unwrap(x) | E::Bind(_, x) => {
            changed |= mark_expr_locals_escaped(x, escaped);
        }
        E::Scope { value, .. } => {
            changed |= mark_expr_locals_escaped(value, escaped);
        }
        E::Conditional(_, a, b) => {
            changed |= mark_expr_locals_escaped(a, escaped);
            changed |= mark_expr_locals_escaped(b, escaped);
        }
        E::Boolean(_, xs) => {
            for x in xs {
                changed |= mark_expr_locals_escaped(x, escaped);
            }
        }
        E::BooleanValue(_, l, r, _) => {
            changed |= mark_expr_locals_escaped(l, escaped);
            changed |= mark_expr_locals_escaped(r, escaped);
        }
        _ => {}
    }
    changed
}

// ---------------------------------------------------------------------------
// Forward flow-sensitive deopt-after-observable-mutation checker
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
struct FlowState {
    alive: bool,
    mutated: bool,
}

impl FlowState {
    fn join(self, other: Self) -> Self {
        match (self.alive, other.alive) {
            (false, false) => Self {
                alive: false,
                mutated: false,
            },
            (true, false) => self,
            (false, true) => other,
            (true, true) => Self {
                alive: true,
                mutated: self.mutated || other.mutated,
            },
        }
    }
}

struct LoopExitState {
    break_mutated: bool,
    continue_mutated: bool,
    exhaust_mutated: bool,
    had_break: bool,
    had_continue: bool,
    had_exhaust: bool,
}

impl LoopExitState {
    fn new() -> Self {
        Self {
            break_mutated: false,
            continue_mutated: false,
            exhaust_mutated: false,
            had_break: false,
            had_continue: false,
            had_exhaust: false,
        }
    }
}

struct SoundnessChecker<'a> {
    f: &'a ir::Function,
    ranges: &'a crate::ranges::RangeFacts<'a>,
    effects: &'a [FuncEffects],
    escaped: &'a [bool],
    eligible: &'a [bool],
    has_deopt: &'a [bool],
    seen_deopt: bool,
    illegal: bool,
}

impl<'a> SoundnessChecker<'a> {
    fn record_deopt(&mut self, state: FlowState) {
        if !state.alive {
            return;
        }
        self.seen_deopt = true;
        if state.mutated {
            self.illegal = true;
        }
    }

    fn record_mutation(&self, state: &mut FlowState, target: &Expr) {
        if state.alive && expr_may_alias_escaped(target, self.escaped) {
            state.mutated = true;
        }
    }

    fn suite(
        &mut self,
        ss: &[S],
        mut state: FlowState,
        mut loop_exit: Option<&mut LoopExitState>,
    ) -> FlowState {
        for s in ss {
            if !state.alive || self.illegal {
                break;
            }
            state = self.stmt(s, state, loop_exit.as_deref_mut());
        }
        state
    }

    fn stmt(
        &mut self,
        s: &S,
        mut state: FlowState,
        mut loop_exit: Option<&mut LoopExitState>,
    ) -> FlowState {
        if !state.alive || self.illegal {
            return state;
        }
        match s {
            S::Clear(_) | S::Move(_, _) => state,
            S::Assign(_, x) | S::Expr(x) => {
                self.expr(x, &mut state);
                state
            }
            S::Return(x) => {
                self.expr(x, &mut state);
                state.alive = false;
                state
            }
            S::Raise(payload) => {
                if let Some(r) = payload {
                    self.expr(&r.exception, &mut state);
                    if let Some(c) = &r.cause {
                        self.expr(c, &mut state);
                    }
                }
                state.alive = false;
                state
            }
            S::Break => {
                if let Some(le) = loop_exit {
                    le.had_break = true;
                    le.break_mutated |= state.mutated;
                }
                state.alive = false;
                state
            }
            S::Continue => {
                if let Some(le) = loop_exit {
                    le.had_continue = true;
                    le.continue_mutated |= state.mutated;
                }
                state.alive = false;
                state
            }
            S::Exhaust => {
                if let Some(le) = loop_exit {
                    le.had_exhaust = true;
                    le.exhaust_mutated |= state.mutated;
                }
                state.alive = false;
                state
            }
            S::Scope { body, .. } => self.suite(body, state, loop_exit),
            S::SetItem(order, table, key, value) => {
                match order {
                    ir::ItemOrder::Assignment => {
                        self.expr(value, &mut state);
                        self.expr(table, &mut state);
                        self.expr(key, &mut state);
                    }
                    ir::ItemOrder::Display => {
                        self.expr(table, &mut state);
                        self.expr(key, &mut state);
                        self.expr(value, &mut state);
                    }
                }
                self.record_mutation(&mut state, table);
                state
            }
            S::AugmentItem(table, key, update, rhs) => {
                self.expr(table, &mut state);
                self.expr(key, &mut state);
                if matches!(table.ty, ir::Type::Dict(_)) {
                    // DictGet on dict[_, int] unboxes from OBJ.
                    self.record_deopt(state);
                } else if table.ty != ir::Type::ListInt {
                    self.record_deopt(state);
                }
                self.expr(rhs, &mut state);
                if binary_op_can_deopt(*update, Some(rhs), false, self.ranges) {
                    self.record_deopt(state);
                }
                self.record_mutation(&mut state, table);
                state
            }
            S::SetField(obj, _, value) => {
                self.expr(value, &mut state);
                self.expr(obj, &mut state);
                self.record_mutation(&mut state, obj);
                state
            }
            S::AugmentField(obj, _, op, rhs) => {
                self.expr(obj, &mut state);
                self.record_deopt(state); // reading PyInt field + arithmetic
                self.expr(rhs, &mut state);
                if binary_op_can_deopt(*op, Some(rhs), false, self.ranges) {
                    self.record_deopt(state);
                }
                self.record_mutation(&mut state, obj);
                state
            }
            S::If(cond, yes, no) => {
                self.expr(cond, &mut state);
                let yes_out = self.suite(yes, state, loop_exit.as_deref_mut());
                let no_out = self.suite(no, state, loop_exit);
                yes_out.join(no_out)
            }
            S::While(cond, body, orelse) => {
                // 2-pass fixed point over the 1-bit `mutated` lattice handles backedge mutations soundly.
                let mut head_mutated = state.mutated;
                let mut total_break_mutated = false;
                let mut had_any_break = false;
                let mut total_exhaust_mutated = false;
                let mut had_any_exhaust = false;
                for _ in 0..2 {
                    let mut cond_state = FlowState {
                        alive: true,
                        mutated: head_mutated,
                    };
                    self.expr(cond, &mut cond_state);
                    // Condition false -> orelse
                    had_any_exhaust = true;
                    total_exhaust_mutated |= cond_state.mutated;

                    let mut le = LoopExitState::new();
                    let body_end = self.suite(body, cond_state, Some(&mut le));
                    if le.had_break {
                        had_any_break = true;
                        total_break_mutated |= le.break_mutated;
                    }
                    if le.had_exhaust {
                        had_any_exhaust = true;
                        total_exhaust_mutated |= le.exhaust_mutated;
                    }
                    let mut backedge = head_mutated;
                    if body_end.alive {
                        backedge |= body_end.mutated;
                    }
                    if le.had_continue {
                        backedge |= le.continue_mutated;
                    }
                    if backedge == head_mutated {
                        break;
                    }
                    head_mutated = backedge;
                }
                let orelse_out = if had_any_exhaust {
                    self.suite(
                        orelse,
                        FlowState {
                            alive: true,
                            mutated: total_exhaust_mutated,
                        },
                        loop_exit,
                    )
                } else {
                    FlowState {
                        alive: false,
                        mutated: false,
                    }
                };
                let break_out = FlowState {
                    alive: had_any_break,
                    mutated: total_break_mutated,
                };
                orelse_out.join(break_out)
            }
            S::For {
                args, body, orelse, ..
            } => {
                for a in args {
                    self.expr(a, &mut state);
                }
                // Check whether `cursor += step` can overflow i64.
                // Note: step == 1 or step == -1 can NEVER overflow because cursor < stop <= i64::MAX
                // (or cursor > stop >= i64::MIN) before the bump!
                let bump_can_deopt = self.ranges.range_cursor(s).is_none()
                    && args.len() == 3
                    && !matches!(const_i64(Some(&args[2])), Some(1 | -1));
                let mut head_mutated = state.mutated;
                let mut total_break_mutated = false;
                let mut had_any_break = false;
                let mut total_exhaust_mutated = state.mutated;
                for _ in 0..2 {
                    let body_in = FlowState {
                        alive: true,
                        mutated: head_mutated,
                    };
                    let mut le = LoopExitState::new();
                    let body_end = self.suite(body, body_in, Some(&mut le));
                    if le.had_break {
                        had_any_break = true;
                        total_break_mutated |= le.break_mutated;
                    }
                    if le.had_exhaust {
                        total_exhaust_mutated |= le.exhaust_mutated;
                    }
                    let mut bump_alive = false;
                    let mut bump_mutated = head_mutated;
                    if body_end.alive {
                        bump_alive = true;
                        bump_mutated |= body_end.mutated;
                    }
                    if le.had_continue {
                        bump_alive = true;
                        bump_mutated |= le.continue_mutated;
                    }
                    if bump_alive && bump_can_deopt {
                        self.record_deopt(FlowState {
                            alive: true,
                            mutated: bump_mutated,
                        });
                    }
                    total_exhaust_mutated |= bump_mutated;
                    if bump_mutated == head_mutated {
                        break;
                    }
                    head_mutated = bump_mutated;
                }
                let orelse_out = self.suite(
                    orelse,
                    FlowState {
                        alive: true,
                        mutated: total_exhaust_mutated,
                    },
                    loop_exit,
                );
                let break_out = FlowState {
                    alive: had_any_break,
                    mutated: total_break_mutated,
                };
                orelse_out.join(break_out)
            }
            S::IterNext {
                kind,
                iterator,
                key,
                value,
                ..
            } => {
                if self.escaped.get(*iterator).copied().unwrap_or(true) {
                    // Advancing an escaped iterator mutates it.
                    state.mutated = true;
                }
                if !matches!(
                    kind,
                    ir::IterNextKind::Utf8Byte
                        | ir::IterNextKind::CodePoint
                        | ir::IterNextKind::String
                ) {
                    if matches!(self.f.locals[*key], ir::Type::Int | ir::Type::ListInt) {
                        self.record_deopt(state);
                    }
                    if let Some(v) = value
                        && matches!(self.f.locals[*v], ir::Type::Int | ir::Type::ListInt)
                    {
                        self.record_deopt(state);
                    }
                }
                state
            }
            S::Try {
                body,
                handlers,
                orelse,
                finalbody,
            } => {
                if !finalbody.is_empty() {
                    self.illegal = true;
                    return state;
                }
                let before_mut = state.mutated;
                let body_out = self.suite(body, state, loop_exit.as_deref_mut());
                // Conservatively assume any mutation anywhere in `body` could have happened before an exception.
                let handler_mut = before_mut
                    || body_out.mutated
                    || suite_may_mutate(body, self.escaped, self.effects);
                let mut combined = if body_out.alive {
                    self.suite(orelse, body_out, loop_exit.as_deref_mut())
                } else {
                    FlowState {
                        alive: false,
                        mutated: false,
                    }
                };
                for h in handlers {
                    let h_in = FlowState {
                        alive: true,
                        mutated: handler_mut,
                    };
                    let h_out = self.suite(&h.body, h_in, loop_exit.as_deref_mut());
                    combined = combined.join(h_out);
                }
                combined
            }
            _ => {
                self.illegal = true;
                state
            }
        }
    }

    fn expr(&mut self, expr: &Expr, state: &mut FlowState) {
        if !state.alive || self.illegal {
            return;
        }
        let small = self.ranges.integer(expr).is_some();
        let inner = expr;
        match &inner.kind {
            E::Local(_) | E::Bool(_) | E::Str(_) | E::Bytes(_) | E::None => {}
            E::Int(n) => {
                if n.parse::<i64>().is_err() {
                    self.record_deopt(*state);
                }
            }
            E::Bind(_, rhs) | E::Present(rhs) | E::Unwrap(rhs) | E::Absent(rhs) => {
                self.expr(rhs, state);
            }
            E::Unary(op, x) => {
                self.expr(x, state);
                if matches!(op, ast::UnaryOp::USub)
                    && x.ty == ir::Type::Int
                    && !small
                    && const_i64(Some(inner)).is_none()
                {
                    self.record_deopt(*state);
                }
            }
            E::Binary(op, a, b, ..) => {
                self.expr(a, state);
                self.expr(b, state);
                if a.ty == ir::Type::Int
                    && b.ty == ir::Type::Int
                    && binary_op_can_deopt(*op, Some(b), small, self.ranges)
                {
                    self.record_deopt(*state);
                }
            }
            E::Compare(args, _) => {
                for a in args {
                    self.expr(a, state);
                }
            }
            E::Boolean(_, args) => {
                let mut cur = *state;
                for a in args {
                    self.expr(a, &mut cur);
                }
                state.mutated |= cur.mutated;
            }
            E::BooleanValue(_, left, right, predicate) => {
                self.expr(left, state);
                if let Some(p) = predicate {
                    self.expr(&p.condition, state);
                }
                let mut rhs_state = *state;
                self.expr(right, &mut rhs_state);
                state.mutated |= rhs_state.mutated;
            }
            E::Conditional(c, a, b) => {
                self.expr(c, state);
                let mut sa = *state;
                let mut sb = *state;
                self.expr(a, &mut sa);
                self.expr(b, &mut sb);
                state.mutated = sa.mutated || sb.mutated;
            }
            E::Scope { body, value, .. } => {
                *state = self.suite(body, *state, None);
                if state.alive {
                    self.expr(value, state);
                }
            }
            E::List(xs) | E::Tuple(xs) | E::Set { values: xs, .. } => {
                for x in xs {
                    let target = x.spread_operand().unwrap_or(x);
                    self.expr(target, state);
                }
            }
            E::Dict(entries) => {
                for e in entries {
                    if let Some(k) = &e.key {
                        self.expr(k, state);
                    }
                    self.expr(&e.value, state);
                }
            }
            E::Exception { message, .. } => {
                if let Some(m) = message {
                    self.expr(m, state);
                }
            }
            E::Field(obj, _) => {
                self.expr(obj, state);
                if matches!(inner.ty, ir::Type::Int | ir::Type::ListInt) && !small {
                    self.record_deopt(*state);
                }
            }
            E::Call(callee, args) => {
                for a in &args.values {
                    self.expr(a, state);
                }
                let callee_spec = self.eligible.get(*callee).copied().unwrap_or(false);
                if callee_spec {
                    if self.has_deopt[*callee] {
                        self.record_deopt(*state);
                    }
                } else if matches!(inner.ty, ir::Type::Int | ir::Type::ListInt) {
                    self.record_deopt(*state);
                }
                // Check observable side effects of the call.
                if let Some(ce) = self.effects.get(*callee) {
                    if ce.has_global_effect {
                        state.mutated = true;
                    }
                    for (param_idx, &val_idx) in args.order.iter().enumerate() {
                        if let Some(arg) = args.values.get(val_idx) {
                            let c_mut = ce.mutates_param.get(param_idx).copied().unwrap_or(true);
                            if c_mut {
                                // A non-spec mutating callee could promote an aliased PyIntList
                                // to `big != null`; reject specializing across such calls.
                                if !callee_spec && !is_primitive_ir_ty(arg.ty) {
                                    self.illegal = true;
                                }
                                self.record_mutation(state, arg);
                            }
                        }
                    }
                } else {
                    state.mutated = true;
                }
            }
            E::Construct { initializer, args } => {
                for a in &args.values {
                    self.expr(a, state);
                }
                let init_spec = self.eligible.get(*initializer).copied().unwrap_or(false);
                if init_spec && self.has_deopt[*initializer] {
                    self.record_deopt(*state);
                }
                if let Some(ce) = self.effects.get(*initializer) {
                    if ce.has_global_effect {
                        state.mutated = true;
                    }
                    for (param_idx, &val_idx) in args.order.iter().enumerate() {
                        if let Some(arg) = args.values.get(val_idx) {
                            let c_mut =
                                ce.mutates_param.get(param_idx + 1).copied().unwrap_or(true);
                            if c_mut {
                                self.record_mutation(state, arg);
                            }
                        }
                    }
                } else {
                    state.mutated = true;
                }
            }
            E::Builtin(b, args) => {
                for a in args {
                    self.expr(a, state);
                }
                if matches!(b, Builtin::ListExtendSnapshot)
                    && args.len() == 2
                    && args[0].ty == ir::Type::ListInt
                    && args[1].ty != ir::Type::ListInt
                {
                    // Extending a PyIntList from a non-ListInt snapshot could promote it to big.
                    self.record_deopt(*state);
                }
                if builtin_has_global_effect(b) {
                    state.mutated = true;
                }
                if builtin_mutates_arg0(b)
                    && let Some(a0) = args.first()
                {
                    self.record_mutation(state, a0);
                }
                if builtin_result_can_deopt(b, args, inner.ty, small) {
                    self.record_deopt(*state);
                }
            }
            _ => {
                self.illegal = true;
            }
        }
    }
}

fn suite_may_mutate(ss: &[S], escaped: &[bool], effects: &[FuncEffects]) -> bool {
    let mut mutated = false;
    crate::ir::walk_statements(ss, &mut |stmt| match stmt {
        S::SetItem(_, table, _, _) | S::AugmentItem(table, _, _, _) => {
            if expr_may_alias_escaped(table, escaped) {
                mutated = true;
            }
        }
        S::SetField(obj, _, _) | S::AugmentField(obj, _, _, _) => {
            if expr_may_alias_escaped(obj, escaped) {
                mutated = true;
            }
        }
        S::IterNext { iterator, .. } => {
            if escaped.get(*iterator).copied().unwrap_or(true) {
                mutated = true;
            }
        }
        _ => {}
    });
    if mutated {
        return true;
    }
    crate::ir::walk_expressions(ss, &mut |expr| match &expr.kind {
        E::Builtin(b, args) => {
            if builtin_has_global_effect(b) {
                mutated = true;
            }
            if builtin_mutates_arg0(b)
                && args
                    .first()
                    .is_some_and(|a0| expr_may_alias_escaped(a0, escaped))
            {
                mutated = true;
            }
        }
        E::Call(callee, args) => {
            if let Some(ce) = effects.get(*callee) {
                if ce.has_global_effect {
                    mutated = true;
                }
                for (p, &v) in args.order.iter().enumerate() {
                    if ce.mutates_param.get(p).copied().unwrap_or(true)
                        && args
                            .values
                            .get(v)
                            .is_some_and(|a| expr_may_alias_escaped(a, escaped))
                    {
                        mutated = true;
                    }
                }
            } else {
                mutated = true;
            }
        }
        E::Construct { initializer, args } => {
            if let Some(ce) = effects.get(*initializer) {
                if ce.has_global_effect {
                    mutated = true;
                }
                for (p, &v) in args.order.iter().enumerate() {
                    if ce.mutates_param.get(p + 1).copied().unwrap_or(true)
                        && args
                            .values
                            .get(v)
                            .is_some_and(|a| expr_may_alias_escaped(a, escaped))
                    {
                        mutated = true;
                    }
                }
            } else {
                mutated = true;
            }
        }
        _ => {}
    });
    mutated
}

pub(super) fn binary_op_can_deopt(
    op: ir::Binary,
    b_expr: Option<&Expr>,
    small: bool,
    ranges: &crate::ranges::RangeFacts<'_>,
) -> bool {
    if small {
        return false;
    }
    match op {
        ir::Binary::BitAnd
        | ir::Binary::BitOr
        | ir::Binary::BitXor
        | ir::Binary::Modulo
        | ir::Binary::RightShift => false,
        ir::Binary::Add | ir::Binary::Subtract | ir::Binary::Multiply | ir::Binary::LeftShift => {
            true
        }
        ir::Binary::FloorDivide => {
            let b_const = const_i64(b_expr);
            let b_range = b_expr.and_then(|e| ranges.integer(e));
            let no_min_neg1 = b_const.is_some_and(|c| c != -1)
                || b_range.is_some_and(|r| r.min > 0 || r.max < -1);
            !no_min_neg1
        }
        _ => true,
    }
}

fn builtin_result_can_deopt(b: &Builtin, args: &[Expr], ty: ir::Type, small: bool) -> bool {
    if !matches!(ty, ir::Type::Int | ir::Type::ListInt) {
        return false;
    }
    match b {
        Builtin::Len
        | Builtin::SplitTextLen
        | Builtin::TryDigitSums(_)
        | Builtin::IntBounded { .. }
        | Builtin::Repeat
        | Builtin::ListExtendBuffer
        | Builtin::StringIntList(_) => false,
        Builtin::ListGet(_)
        | Builtin::ListGetBounded { .. }
        | Builtin::ListGetBoundedInBounds { .. }
        | Builtin::SequenceGetInBounds
        | Builtin::Pop
        | Builtin::Slice => !args.first().is_some_and(|a| a.ty == ir::Type::ListInt),
        Builtin::BytesGet => false, // bytes[i] is always in 0..=255
        _ => !small,
    }
}

// ---------------------------------------------------------------------------
// Entry-guard dispatch wrapper for specialized functions
// ---------------------------------------------------------------------------

#[allow(clippy::too_many_arguments)]
pub(super) fn emit_spec_dispatch_wrapper(
    asm: &mut Assembly,
    owner: cilly::class::ClassDefIdx,
    types: ManagedTypes,
    fields: RuntimeFields,
    wrapper_ref: Interned<MethodRef>,
    wrapper_access: Access,
    wrapper_params: Vec<Option<Interned<cilly::IString>>>,
    wrapper_param_types: &[Type],
    wrapper_ret: Type,
    plan: &SpecFunctionInfo,
) {
    let py_int = types.py_int;
    let py_int_list = types.py_int_list;
    let py_int_ty = Type::ClassRef(py_int);
    let py_int_list_ty = Type::ClassRef(py_int_list);
    let mut locals: Vec<Type> = Vec::new();
    let mut blocks: Vec<Vec<Root>> = vec![vec![]];
    let mut cur: usize = 0;

    let new_block = |blocks: &mut Vec<Vec<Root>>| -> u32 {
        let id = blocks.len() as u32;
        blocks.push(vec![]);
        id
    };

    let slow_bb = new_block(&mut blocks);
    let mut spec_args: Vec<Node> = Vec::with_capacity(plan.spec_params.len() + 1);

    // Check entry preconditions for every PyInt / PyIntList / OBJ-to-I64/ListInt parameter.
    for (i, (&src_ty, &dst_ty)) in wrapper_param_types
        .iter()
        .zip(&plan.spec_params)
        .enumerate()
    {
        if src_ty == py_int_ty && dst_ty == I64 {
            // Check arg.big == null via ldarga + ldfld PyInt::big.
            let addr = asm.alloc_node(CILNode::LdArgA(i as u32));
            let big = asm.ld_field(addr, fields.py_int_big);
            let null = {
                let object_class = ClassRef::object(asm);
                asm.alloc_node(Const::Null(object_class))
            };
            let is_small = asm.alloc_node(CILNode::BinOp(big, null, BinOp::Eq));
            let next_bb = new_block(&mut blocks);
            let br_ok = asm.branch(next_bb, 0, Some(BranchCond::True(is_small)));
            let br_slow = asm.branch(slow_bb, 0, None);
            blocks[cur].push(br_ok);
            blocks[cur].push(br_slow);
            cur = next_bb as usize;

            let addr2 = asm.alloc_node(CILNode::LdArgA(i as u32));
            let small = asm.ld_field(addr2, fields.py_int_small);
            spec_args.push(small);
        } else if src_ty == py_int_list_ty && dst_ty == py_int_list_ty {
            let arg = asm.alloc_node(CILNode::LdArg(i as u32));
            let sig = asm.sig([py_int_list_ty], Type::Bool);
            let is_small_ref =
                asm.new_methodref(py_int_list, "IsSmall", sig, MethodKind::Static, []);
            let is_small = asm.alloc_node(CILNode::call(is_small_ref, [arg]));
            let next_bb = new_block(&mut blocks);
            let br_ok = asm.branch(next_bb, 0, Some(BranchCond::True(is_small)));
            let br_slow = asm.branch(slow_bb, 0, None);
            blocks[cur].push(br_ok);
            blocks[cur].push(br_slow);
            cur = next_bb as usize;

            spec_args.push(asm.alloc_node(CILNode::LdArg(i as u32)));
        } else if src_ty == OBJ && dst_ty == I64 {
            // Public unsplit wrapper taking OBJ for an int parameter.
            let arg = asm.alloc_node(CILNode::LdArg(i as u32));
            let from_sig = asm.sig([OBJ], py_int_ty);
            let from_ref =
                asm.new_methodref(py_int, "FromObject", from_sig, MethodKind::Static, []);
            let parsed = asm.alloc_node(CILNode::call(from_ref, [arg]));
            let tmp = locals.len() as u32;
            locals.push(py_int_ty);
            let st = asm.st_loc(tmp, parsed);
            blocks[cur].push(st);

            let addr = asm.alloc_node(CILNode::LdLocA(tmp));
            let big = asm.ld_field(addr, fields.py_int_big);
            let null = {
                let object_class = ClassRef::object(asm);
                asm.alloc_node(Const::Null(object_class))
            };
            let is_small = asm.alloc_node(CILNode::BinOp(big, null, BinOp::Eq));
            let next_bb = new_block(&mut blocks);
            let br_ok = asm.branch(next_bb, 0, Some(BranchCond::True(is_small)));
            let br_slow = asm.branch(slow_bb, 0, None);
            blocks[cur].push(br_ok);
            blocks[cur].push(br_slow);
            cur = next_bb as usize;

            let addr2 = asm.alloc_node(CILNode::LdLocA(tmp));
            let small = asm.ld_field(addr2, fields.py_int_small);
            spec_args.push(small);
        } else if src_ty == OBJ && dst_ty == py_int_list_ty {
            let arg = asm.alloc_node(CILNode::LdArg(i as u32));
            let from_sig = asm.sig([OBJ], py_int_list_ty);
            let from_ref =
                asm.new_methodref(py_int_list, "FromObject", from_sig, MethodKind::Static, []);
            let list = asm.alloc_node(CILNode::call(from_ref, [arg]));
            let tmp = locals.len() as u32;
            locals.push(py_int_list_ty);
            let st = asm.st_loc(tmp, list);
            blocks[cur].push(st);

            let list_node = asm.ld_loc(tmp);
            let sig = asm.sig([py_int_list_ty], Type::Bool);
            let is_small_ref =
                asm.new_methodref(py_int_list, "IsSmall", sig, MethodKind::Static, []);
            let is_small = asm.alloc_node(CILNode::call(is_small_ref, [list_node]));
            let next_bb = new_block(&mut blocks);
            let br_ok = asm.branch(next_bb, 0, Some(BranchCond::True(is_small)));
            let br_slow = asm.branch(slow_bb, 0, None);
            blocks[cur].push(br_ok);
            blocks[cur].push(br_slow);
            cur = next_bb as usize;

            spec_args.push(asm.ld_loc(tmp));
        } else {
            let arg = asm.alloc_node(CILNode::LdArg(i as u32));
            let converted = if src_ty == dst_ty {
                arg
            } else if src_ty == OBJ && dst_ty == Type::Bool {
                asm.unbox_any(arg, Type::Bool)
            } else if src_ty == OBJ && dst_ty == Type::PlatformString {
                asm.checked_cast(arg, types.string_ref)
            } else if src_ty == OBJ
                && let Type::ClassRef(cref) = dst_ty
                && !asm[cref].is_valuetype()
            {
                asm.checked_cast(arg, cref)
            } else {
                arg
            };
            spec_args.push(converted);
        }
    }

    let out_slot = if plan.has_out_result {
        let s = locals.len() as u32;
        locals.push(plan.spec_ret_val_ty);
        spec_args.push(asm.alloc_node(CILNode::LdLocA(s)));
        Some(s)
    } else {
        None
    };

    // Call __imre_spec_{i} and return or branch to slow_bb on Deopt.
    if !plan.can_fail && !plan.has_deopt {
        if plan.spec_method_ret == Type::Void {
            let call = asm.alloc_root(CILRoot::call(plan.spec_ref, spec_args));
            blocks[cur].push(call);
            if wrapper_ret == Type::Void {
                let r = asm.alloc_root(CILRoot::VoidRet);
                blocks[cur].push(r);
            } else {
                let null = {
                    let object_class = ClassRef::object(asm);
                    asm.alloc_node(Const::Null(object_class))
                };
                let r = asm.alloc_root(CILRoot::Ret(null));
                blocks[cur].push(r);
            }
        } else {
            let call = asm.alloc_node(CILNode::call(plan.spec_ref, spec_args));
            let ret_val = convert_wrapper_ret(asm, py_int, call, plan.spec_ret_val_ty, wrapper_ret);
            let r = asm.alloc_root(CILRoot::Ret(ret_val));
            blocks[cur].push(r);
        }
    } else if !plan.can_fail && plan.has_deopt {
        let ok = asm.alloc_node(CILNode::call(plan.spec_ref, spec_args));
        let ok_bb = new_block(&mut blocks);
        let br_ok = asm.branch(ok_bb, 0, Some(BranchCond::True(ok)));
        let br_slow = asm.branch(slow_bb, 0, None);
        blocks[cur].push(br_ok);
        blocks[cur].push(br_slow);

        cur = ok_bb as usize;
        if let Some(slot) = out_slot {
            let loaded = asm.ld_loc(slot);
            let ret_val =
                convert_wrapper_ret(asm, py_int, loaded, plan.spec_ret_val_ty, wrapper_ret);
            let r = asm.alloc_root(CILRoot::Ret(ret_val));
            blocks[cur].push(r);
        } else if wrapper_ret == Type::Void {
            let r = asm.alloc_root(CILRoot::VoidRet);
            blocks[cur].push(r);
        } else {
            let null = {
                let object_class = ClassRef::object(asm);
                asm.alloc_node(Const::Null(object_class))
            };
            let r = asm.alloc_root(CILRoot::Ret(null));
            blocks[cur].push(r);
        }
    } else {
        // plan.can_fail == true -> spec_ref returns OBJ (null = ok, DeoptSentinel = deopt, else Failure).
        let status_node = asm.alloc_node(CILNode::call(plan.spec_ref, spec_args));
        let status_slot = locals.len() as u32;
        locals.push(OBJ);
        let st = asm.st_loc(status_slot, status_node);
        blocks[cur].push(st);

        let st_load = asm.ld_loc(status_slot);
        let null = {
            let object_class = ClassRef::object(asm);
            asm.alloc_node(Const::Null(object_class))
        };
        let is_ok = asm.alloc_node(CILNode::BinOp(st_load, null, BinOp::Eq));
        let ok_bb = new_block(&mut blocks);
        let err_bb = new_block(&mut blocks);
        let br_ok = asm.branch(ok_bb, 0, Some(BranchCond::True(is_ok)));
        let br_err = asm.branch(err_bb, 0, None);
        blocks[cur].push(br_ok);
        blocks[cur].push(br_err);

        // ok_bb
        cur = ok_bb as usize;
        if let Some(slot) = out_slot {
            let loaded = asm.ld_loc(slot);
            let ret_val =
                convert_wrapper_ret(asm, py_int, loaded, plan.spec_ret_val_ty, wrapper_ret);
            let r = asm.alloc_root(CILRoot::Ret(ret_val));
            blocks[cur].push(r);
        } else {
            let null2 = {
                let object_class = ClassRef::object(asm);
                asm.alloc_node(Const::Null(object_class))
            };
            let r = asm.alloc_root(CILRoot::Ret(null2));
            blocks[cur].push(r);
        }

        // err_bb: either DeoptSentinel (branch to slow_bb) or Python Failure (return directly).
        cur = err_bb as usize;
        if plan.has_deopt {
            let st_load2 = asm.ld_loc(status_slot);
            let sentinel = asm.alloc_node(CILNode::LdStaticField(fields.deopt_sentinel));
            let is_deopt = asm.alloc_node(CILNode::BinOp(st_load2, sentinel, BinOp::Eq));
            let fail_bb = new_block(&mut blocks);
            let br_deopt = asm.branch(slow_bb, 0, Some(BranchCond::True(is_deopt)));
            let br_fail = asm.branch(fail_bb, 0, None);
            blocks[cur].push(br_deopt);
            blocks[cur].push(br_fail);
            cur = fail_bb as usize;
        }
        let st_fail = asm.ld_loc(status_slot);
        let r = asm.alloc_root(CILRoot::Ret(st_fail));
        blocks[cur].push(r);
    }

    // slow_bb: forward all original arguments to __imre_slow_{i}.
    cur = slow_bb as usize;
    let slow_args: Vec<Node> = (0..wrapper_param_types.len())
        .map(|i| asm.alloc_node(CILNode::LdArg(i as u32)))
        .collect();
    if wrapper_ret == Type::Void {
        let call = asm.alloc_root(CILRoot::call(plan.slow_ref, slow_args));
        let r = asm.alloc_root(CILRoot::VoidRet);
        blocks[cur].push(call);
        blocks[cur].push(r);
    } else {
        let call = asm.alloc_node(CILNode::call(plan.slow_ref, slow_args));
        let r = asm.alloc_root(CILRoot::Ret(call));
        blocks[cur].push(r);
    }

    let reference = &asm[wrapper_ref];
    let name = reference.name();
    let sig = reference.sig();
    let body = MethodImpl::MethodBody {
        blocks: blocks
            .into_iter()
            .enumerate()
            .map(|(idx, roots)| BasicBlock::new(roots, idx as u32, None))
            .collect(),
        locals: locals
            .into_iter()
            .map(|ty| (None, asm.alloc_type(ty)))
            .collect(),
    };
    asm.new_method(MethodDef::new(
        wrapper_access,
        owner,
        name,
        sig,
        MethodKind::Static,
        body,
        wrapper_params,
    ));
}

fn convert_wrapper_ret(
    asm: &mut Assembly,
    py_int: Interned<ClassRef>,
    val: Node,
    from: Type,
    to: Type,
) -> Node {
    if from == to {
        return val;
    }
    let py_int_ty = Type::ClassRef(py_int);
    match (from, to) {
        (Type::PlatformString, OBJ) => val,
        (Type::ClassRef(cref), OBJ) if !asm[cref].is_valuetype() => val,
        (I64, to) if to == py_int_ty => {
            let sig = asm.sig([I64], py_int_ty);
            let m = asm.new_methodref(py_int, "FromInt64", sig, MethodKind::Static, []);
            asm.alloc_node(CILNode::call(m, [val]))
        }
        (I64, OBJ) => {
            let sig = asm.sig([I64], OBJ);
            let m = asm.new_methodref(py_int, "Box", sig, MethodKind::Static, []);
            asm.alloc_node(CILNode::call(m, [val]))
        }
        (Type::Bool, OBJ) => {
            let support = asm.alloc_string("Imre.Managed");
            let runtime_name = asm.alloc_string("Imre.Managed.Runtime");
            let runtime =
                asm.alloc_class_ref(ClassRef::new(runtime_name, Some(support), false, [].into()));
            let sig = asm.sig([Type::Bool], OBJ);
            let m = asm.new_methodref(runtime, "Boolean", sig, MethodKind::Static, []);
            asm.alloc_node(CILNode::call(m, [val]))
        }
        (_, OBJ) => asm.box_value(val, from),
        _ => val,
    }
}

// ---------------------------------------------------------------------------
// Speculative I64 & direct PyIntList.small Body helpers
// ---------------------------------------------------------------------------

impl<'a> Body<'a> {
    pub(super) fn spec_deopt_target(&self) -> u32 {
        self.spec_deopt
            .expect("deopt emitted inside spec function with has_deopt == false")
    }

    /// Branch to `deopt` if `cond` is true, else continue in a fresh block.
    pub(super) fn spec_deopt_if(&mut self, cond: Node) {
        let deopt = self.spec_deopt_target();
        let ok = self.block();
        self.branch(cond, deopt, ok);
        self.current = Some(ok);
    }

    /// Branch to `deopt` if `cond` is false, else continue in a fresh block.
    pub(super) fn spec_deopt_unless(&mut self, cond: Node) {
        let deopt = self.spec_deopt_target();
        let ok = self.block();
        self.branch(cond, ok, deopt);
        self.current = Some(ok);
    }

    /// Convert an unchecked `PyInt` or `OBJ` value into `I64`, deopting if outside Int64 range.
    pub(super) fn spec_unbox_int(&mut self, value: Value) -> Value {
        if value.ty == I64 {
            return value;
        }
        let py_int_ty = self.py_int_type();
        let slot = if value.ty == py_int_ty {
            match value.kind {
                ValueKind::Local(s) | ValueKind::Temp(s) => s,
                _ => self.save_as(value.node, py_int_ty),
            }
        } else {
            let obj = self.value_as(value, OBJ);
            let parsed = self.from_object_py_int(obj);
            self.save_as(parsed, py_int_ty)
        };
        let addr = self.asm.alloc_node(CILNode::LdLocA(slot));
        let big = self.asm.ld_field(addr, self.fields.py_int_big);
        let null = self.none();
        let is_small = self.asm.alloc_node(CILNode::BinOp(big, null, BinOp::Eq));
        self.spec_deopt_unless(is_small);
        let addr2 = self.asm.alloc_node(CILNode::LdLocA(slot));
        let small = self.asm.ld_field(addr2, self.fields.py_int_small);
        Value::deferred(small, I64)
    }

    /// Verify that a `PyIntList` from an unchecked source has `big == null`, deopting otherwise.
    pub(super) fn spec_check_int_list(&mut self, value: Value) -> Value {
        let list = self.ensure_reusable_int_list(value);
        let py_int_list = self.py_int_list_type();
        let is_small =
            self.py_int_list_call("IsSmall", &[py_int_list], Type::Bool, vec![list.node]);
        self.spec_deopt_unless(is_small);
        list
    }

    /// Emit checked `I64` addition (`a + b`), deopting on signed 64-bit overflow.
    pub(super) fn spec_checked_add(
        &mut self,
        a: Value,
        a_const: Option<i64>,
        b: Value,
        b_const: Option<i64>,
    ) -> Value {
        if let Some(c) = b_const {
            return self.spec_checked_add_const(a, c);
        }
        if let Some(c) = a_const {
            return self.spec_checked_add_const(b, c);
        }
        let a = self.materialize_if_needed(a);
        let b = self.materialize_if_needed(b);
        let sum = self
            .asm
            .alloc_node(CILNode::BinOp(a.node, b.node, BinOp::Add));
        let r = self.save_as(sum, I64);
        let r_node = self.asm.ld_loc(r);
        let xor_a = self
            .asm
            .alloc_node(CILNode::BinOp(a.node, r_node, BinOp::XOr));
        let r_node2 = self.asm.ld_loc(r);
        let xor_b = self
            .asm
            .alloc_node(CILNode::BinOp(b.node, r_node2, BinOp::XOr));
        let both = self
            .asm
            .alloc_node(CILNode::BinOp(xor_a, xor_b, BinOp::And));
        let zero = self.asm.alloc_node(Const::I64(0));
        let ovf = self.asm.alloc_node(CILNode::BinOp(both, zero, BinOp::Lt));
        self.spec_deopt_if(ovf);
        self.temp_value(r)
    }

    pub(super) fn spec_checked_add_const(&mut self, a: Value, c: i64) -> Value {
        if c == 0 {
            return a;
        }
        let a = self.materialize_if_needed(a);
        let limit = if c > 0 { i64::MAX - c } else { i64::MIN - c };
        let lim_node = self.asm.alloc_node(Const::I64(limit));
        let cmp = if c > 0 { BinOp::Gt } else { BinOp::Lt };
        let ovf = self.asm.alloc_node(CILNode::BinOp(a.node, lim_node, cmp));
        self.spec_deopt_if(ovf);
        let c_node = self.asm.alloc_node(Const::I64(c));
        let sum = self
            .asm
            .alloc_node(CILNode::BinOp(a.node, c_node, BinOp::Add));
        Value::deferred(sum, I64)
    }

    /// Emit checked `I64` subtraction (`a - b`), deopting on signed 64-bit overflow.
    pub(super) fn spec_checked_sub(&mut self, a: Value, b: Value, b_const: Option<i64>) -> Value {
        if let Some(c) = b_const {
            if c == 0 {
                return a;
            }
            if c != i64::MIN {
                return self.spec_checked_add_const(a, -c);
            }
        }
        let a = self.materialize_if_needed(a);
        let b = self.materialize_if_needed(b);
        let diff = self
            .asm
            .alloc_node(CILNode::BinOp(a.node, b.node, BinOp::Sub));
        let r = self.save_as(diff, I64);
        let xor_ab = self
            .asm
            .alloc_node(CILNode::BinOp(a.node, b.node, BinOp::XOr));
        let r_node = self.asm.ld_loc(r);
        let xor_ar = self
            .asm
            .alloc_node(CILNode::BinOp(a.node, r_node, BinOp::XOr));
        let both = self
            .asm
            .alloc_node(CILNode::BinOp(xor_ab, xor_ar, BinOp::And));
        let zero = self.asm.alloc_node(Const::I64(0));
        let ovf = self.asm.alloc_node(CILNode::BinOp(both, zero, BinOp::Lt));
        self.spec_deopt_if(ovf);
        self.temp_value(r)
    }

    /// Emit checked `I64` multiplication (`a * b`), using a 1-branch range check for constants
    /// and `PyInt.TryMulInt64` (`Math.BigMul`) for dynamic operands.
    pub(super) fn spec_checked_mul(
        &mut self,
        a: Value,
        a_const: Option<i64>,
        b: Value,
        b_const: Option<i64>,
    ) -> Value {
        if let Some(c) = b_const {
            return self.spec_checked_mul_const(a, c);
        }
        if let Some(c) = a_const {
            return self.spec_checked_mul_const(b, c);
        }
        let res_slot = self.slot(I64);
        let res_ref = self.asm.alloc_node(CILNode::LdLocA(res_slot));
        let ref_i64 = Type::Ref(self.fields.i64_interned);
        let ok = self.py_int_call(
            "TryMulInt64",
            &[I64, I64, ref_i64],
            Type::Bool,
            vec![a.node, b.node, res_ref],
        );
        self.spec_deopt_unless(ok);
        self.temp_value(res_slot)
    }

    fn spec_checked_mul_const(&mut self, a: Value, c: i64) -> Value {
        if c == 0 {
            self.discard(a);
            return Value::pure(self.asm.alloc_node(Const::I64(0)), I64);
        }
        if c == 1 {
            return a;
        }
        if c == -1 {
            return self.spec_checked_neg(a);
        }
        let a = self.materialize_if_needed(a);
        let (lo, hi) = if c > 0 {
            (i64::MIN / c, i64::MAX / c)
        } else {
            (i64::MAX / c, i64::MIN / c)
        };
        let lo_node = self.asm.alloc_node(Const::I64(lo));
        let shifted = self
            .asm
            .alloc_node(CILNode::BinOp(a.node, lo_node, BinOp::Sub));
        let span = hi.wrapping_sub(lo);
        let span_node = self.asm.alloc_node(Const::I64(span));
        let ovf = self
            .asm
            .alloc_node(CILNode::BinOp(shifted, span_node, BinOp::GtUn));
        self.spec_deopt_if(ovf);
        let c_node = self.asm.alloc_node(Const::I64(c));
        let prod = self
            .asm
            .alloc_node(CILNode::BinOp(a.node, c_node, BinOp::Mul));
        Value::deferred(prod, I64)
    }

    pub(super) fn spec_checked_neg(&mut self, a: Value) -> Value {
        let a = self.materialize_if_needed(a);
        let min = self.asm.alloc_node(Const::I64(i64::MIN));
        let ovf = self.asm.alloc_node(CILNode::BinOp(a.node, min, BinOp::Eq));
        self.spec_deopt_if(ovf);
        let zero = self.asm.alloc_node(Const::I64(0));
        let neg = self
            .asm
            .alloc_node(CILNode::BinOp(zero, a.node, BinOp::Sub));
        Value::deferred(neg, I64)
    }

    /// Emit checked `I64` left shift (`a << b`), preserving ValueError on negative shift and deopting on overflow.
    pub(super) fn spec_checked_shl(
        &mut self,
        a: Value,
        b: Value,
        b_const: Option<i64>,
        flow: Flow,
    ) -> Value {
        if let Some(shift) = b_const
            && (0..64).contains(&shift)
        {
            if shift == 0 {
                return a;
            }
            let a = self.materialize_if_needed(a);
            let s32 = self.asm.alloc_node(Const::I32(shift as i32));
            let shifted = self.asm.alloc_node(CILNode::BinOp(a.node, s32, BinOp::Shl));
            let r = self.save_as(shifted, I64);
            let r_node = self.asm.ld_loc(r);
            let s32_2 = self.asm.alloc_node(Const::I32(shift as i32));
            let back = self
                .asm
                .alloc_node(CILNode::BinOp(r_node, s32_2, BinOp::Shr));
            let same = self.asm.alloc_node(CILNode::BinOp(back, a.node, BinOp::Eq));
            self.spec_deopt_unless(same);
            return self.temp_value(r);
        }
        // Dynamic shift: fall back cleanly through PyInt helper -> unbox-or-deopt.
        let res = self.integer_checked_op("LeftShiftInt", &[a, b], flow);
        self.spec_unbox_int(res)
    }

    /// Direct inline `PyIntList` element load on `list.small` (`long[]`) when `big == null` is guaranteed.
    pub(super) fn spec_get_int_list(
        &mut self,
        receiver: Value,
        index: Value,
        index_nonneg: bool,
        index_zero: bool,
        flow: Flow,
    ) -> Value {
        let list = self.ensure_reusable_int_list(receiver);
        let hoisted = match list.kind {
            ValueKind::Local(slot) => self.hoisted_int_lists.get(&slot).copied(),
            _ => None,
        };
        let i32_ty = Type::Int(cilly::Int::I32);
        if index_zero {
            let count_i32 = if let Some(s) = hoisted.and_then(|h| h.cnt32_slot) {
                self.asm.ld_loc(s)
            } else {
                self.asm.ld_field(list.node, self.fields.py_int_list_count)
            };
            let zero32 = self.asm.alloc_node(Const::I32(0));
            let empty = self
                .asm
                .alloc_node(CILNode::BinOp(count_i32, zero32, BinOp::Eq));
            let bad = self.block();
            let ok = self.block();
            self.branch(empty, bad, ok);
            self.current = Some(bad);
            let err = self.py_int_list_call("IndexOutOfRange", &[], OBJ, vec![]);
            self.fail_with(err, flow);
            self.current = Some(ok);
            let arr = if let Some(s) = hoisted.and_then(|h| h.arr_slot) {
                self.asm.ld_loc(s)
            } else {
                self.asm.ld_field(list.node, self.fields.py_int_list_small)
            };
            let z = self.asm.alloc_node(Const::I32(0));
            let elem = self.asm.alloc_node(CILNode::LdElem {
                array: arr,
                index: z,
                elem: self.fields.i64_interned,
            });
            return Value::deferred(elem, I64);
        }

        let count_slot = if let Some(s) = hoisted.and_then(|h| h.cnt64_slot) {
            s
        } else {
            let count_i32 = self.asm.ld_field(list.node, self.fields.py_int_list_count);
            let count_i64 = self
                .asm
                .int_cast(count_i32, cilly::Int::I64, ExtendKind::SignExtend);
            self.save_as(count_i64, I64)
        };
        let idx_slot = self.save_as(index.node, I64);

        if !index_nonneg {
            let idx_val = self.asm.ld_loc(idx_slot);
            let zero = self.asm.alloc_node(Const::I64(0));
            let is_neg = self
                .asm
                .alloc_node(CILNode::BinOp(idx_val, zero, BinOp::Lt));
            let adj = self.block();
            let check = self.block();
            self.branch(is_neg, adj, check);
            self.current = Some(adj);
            let idx_val2 = self.asm.ld_loc(idx_slot);
            let cnt = self.asm.ld_loc(count_slot);
            let fixed = self
                .asm
                .alloc_node(CILNode::BinOp(idx_val2, cnt, BinOp::Add));
            self.store(idx_slot, fixed);
            self.jump(check);
            self.current = Some(check);
        }

        let idx_chk = self.asm.ld_loc(idx_slot);
        let cnt_chk = self.asm.ld_loc(count_slot);
        let bad = self.block();
        let ok = self.block();
        let br_ok = self.asm.branch(
            ok,
            0,
            Some(BranchCond::Lt(idx_chk, cnt_chk, CmpKind::Unsigned)),
        );
        self.push(br_ok);
        self.jump(bad);

        self.current = Some(bad);
        let err = self.py_int_list_call("IndexOutOfRange", &[], OBJ, vec![]);
        self.fail_with(err, flow);

        self.current = Some(ok);
        let arr = if let Some(s) = hoisted.and_then(|h| h.arr_slot) {
            self.asm.ld_loc(s)
        } else {
            self.asm.ld_field(list.node, self.fields.py_int_list_small)
        };
        let idx_ok = self.asm.ld_loc(idx_slot);
        let idx32 = self
            .asm
            .int_cast(idx_ok, cilly::Int::I32, ExtendKind::SignExtend);
        let _ = i32_ty;
        let elem = self.asm.alloc_node(CILNode::LdElem {
            array: arr,
            index: idx32,
            elem: self.fields.i64_interned,
        });
        Value::deferred(elem, I64)
    }

    /// Direct inline in-bounds load `list.small[(int)index]` (`big == null` guaranteed).
    pub(super) fn spec_get_int_list_in_bounds(&mut self, receiver: Value, index: Value) -> Value {
        let py_int_list = self.py_int_list_type();
        let arr = if let ValueKind::Local(slot) = receiver.kind
            && let Some(s) = self.hoisted_int_lists.get(&slot).and_then(|h| h.arr_slot)
        {
            self.asm.ld_loc(s)
        } else {
            let list = self.value_as(receiver, py_int_list);
            self.asm.ld_field(list, self.fields.py_int_list_small)
        };
        let idx32 = self
            .asm
            .int_cast(index.node, cilly::Int::I32, ExtendKind::SignExtend);
        let elem = self.asm.alloc_node(CILNode::LdElem {
            array: arr,
            index: idx32,
            elem: self.fields.i64_interned,
        });
        Value::deferred(elem, I64)
    }

    /// Direct inline `list.small[(int)idx] = val` with exact Python bounds checking.
    pub(super) fn spec_set_int_list(
        &mut self,
        tbl: Value,
        idx: Value,
        val: Value,
        index_nonneg: bool,
        index_zero: bool,
        flow: Flow,
    ) {
        let list = self.ensure_reusable_int_list(tbl);
        let hoisted = match list.kind {
            ValueKind::Local(slot) => self.hoisted_int_lists.get(&slot).copied(),
            _ => None,
        };
        let val = self.materialize_if_needed(val);
        if index_zero {
            let count_i32 = if let Some(s) = hoisted.and_then(|h| h.cnt32_slot) {
                self.asm.ld_loc(s)
            } else {
                self.asm.ld_field(list.node, self.fields.py_int_list_count)
            };
            let zero32 = self.asm.alloc_node(Const::I32(0));
            let empty = self
                .asm
                .alloc_node(CILNode::BinOp(count_i32, zero32, BinOp::Eq));
            let bad = self.block();
            let ok = self.block();
            self.branch(empty, bad, ok);
            self.current = Some(bad);
            let err = self.py_int_list_call("AssignIndexOutOfRange", &[], OBJ, vec![]);
            self.fail_with(err, flow);
            self.current = Some(ok);
            let arr = if let Some(s) = hoisted.and_then(|h| h.arr_slot) {
                self.asm.ld_loc(s)
            } else {
                self.asm.ld_field(list.node, self.fields.py_int_list_small)
            };
            let z = self.asm.alloc_node(Const::I32(0));
            let st = self.asm.alloc_root(CILRoot::StElem {
                array: arr,
                index: z,
                value: val.node,
                elem: self.fields.i64_interned,
            });
            self.push(st);
            return;
        }

        let count_slot = if let Some(s) = hoisted.and_then(|h| h.cnt64_slot) {
            s
        } else {
            let count_i32 = self.asm.ld_field(list.node, self.fields.py_int_list_count);
            let count_i64 = self
                .asm
                .int_cast(count_i32, cilly::Int::I64, ExtendKind::SignExtend);
            self.save_as(count_i64, I64)
        };
        let idx_slot = self.save_as(idx.node, I64);

        if !index_nonneg {
            let idx_val = self.asm.ld_loc(idx_slot);
            let zero = self.asm.alloc_node(Const::I64(0));
            let is_neg = self
                .asm
                .alloc_node(CILNode::BinOp(idx_val, zero, BinOp::Lt));
            let adj = self.block();
            let check = self.block();
            self.branch(is_neg, adj, check);
            self.current = Some(adj);
            let idx_val2 = self.asm.ld_loc(idx_slot);
            let cnt = self.asm.ld_loc(count_slot);
            let fixed = self
                .asm
                .alloc_node(CILNode::BinOp(idx_val2, cnt, BinOp::Add));
            self.store(idx_slot, fixed);
            self.jump(check);
            self.current = Some(check);
        }

        let idx_chk = self.asm.ld_loc(idx_slot);
        let cnt_chk = self.asm.ld_loc(count_slot);
        let bad = self.block();
        let ok = self.block();
        let br_ok = self.asm.branch(
            ok,
            0,
            Some(BranchCond::Lt(idx_chk, cnt_chk, CmpKind::Unsigned)),
        );
        self.push(br_ok);
        self.jump(bad);

        self.current = Some(bad);
        let err = self.py_int_list_call("AssignIndexOutOfRange", &[], OBJ, vec![]);
        self.fail_with(err, flow);

        self.current = Some(ok);
        let arr = if let Some(s) = hoisted.and_then(|h| h.arr_slot) {
            self.asm.ld_loc(s)
        } else {
            self.asm.ld_field(list.node, self.fields.py_int_list_small)
        };
        let idx_ok = self.asm.ld_loc(idx_slot);
        let idx32 = self
            .asm
            .int_cast(idx_ok, cilly::Int::I32, ExtendKind::SignExtend);
        let st = self.asm.alloc_root(CILRoot::StElem {
            array: arr,
            index: idx32,
            value: val.node,
            elem: self.fields.i64_interned,
        });
        self.push(st);
    }

    /// Direct inline `PyIntList.append(i64)` on `small[]` with slow resize fallback.
    pub(super) fn spec_append_int_list(&mut self, receiver: Value, value: Value) {
        let py_int_list = self.py_int_list_type();
        let i32_ty = Type::Int(cilly::Int::I32);
        let list = self.ensure_reusable_int_list(receiver);
        let val = self.materialize_if_needed(value);
        let c_node = self.asm.ld_field(list.node, self.fields.py_int_list_count);
        let c_slot = self.save_as(c_node, i32_ty);
        let arr_node = self.asm.ld_field(list.node, self.fields.py_int_list_small);
        let arr_slot = self.save_as(arr_node, self.fields.long_array_ty);
        let arr_for_len = self.asm.ld_loc(arr_slot);
        let len_node = self.asm.alloc_node(CILNode::LdLen(arr_for_len));
        let c_chk = self.asm.ld_loc(c_slot);

        let fast = self.block();
        let slow = self.block();
        let done = self.block();
        let br_fast = self.asm.branch(
            fast,
            0,
            Some(BranchCond::Lt(c_chk, len_node, CmpKind::Unsigned)),
        );
        self.push(br_fast);
        self.jump(slow);

        self.current = Some(fast);
        let arr_w = self.asm.ld_loc(arr_slot);
        let c_w = self.asm.ld_loc(c_slot);
        let st_elem = self.asm.alloc_root(CILRoot::StElem {
            array: arr_w,
            index: c_w,
            value: val.node,
            elem: self.fields.i64_interned,
        });
        self.push(st_elem);
        let c_inc_src = self.asm.ld_loc(c_slot);
        let one = self.asm.alloc_node(Const::I32(1));
        let c_next = self
            .asm
            .alloc_node(CILNode::BinOp(c_inc_src, one, BinOp::Add));
        let st_cnt = self
            .asm
            .set_field(self.fields.py_int_list_count, list.node, c_next);
        self.push(st_cnt);
        self.jump(done);

        self.current = Some(slow);
        self.py_int_list_call_void(
            "GrowAndAppendInt64",
            &[py_int_list, I64],
            vec![list.node, val.node],
        );
        self.jump(done);

        self.current = Some(done);
    }

    /// Direct inline `PyIntList.pop()` on `small[]` (`big == null` guaranteed).
    pub(super) fn spec_pop_int_list(&mut self, receiver: Value, flow: Flow) -> Value {
        let i32_ty = Type::Int(cilly::Int::I32);
        let list = self.ensure_reusable_int_list(receiver);
        let c_node = self.asm.ld_field(list.node, self.fields.py_int_list_count);
        let c_slot = self.save_as(c_node, i32_ty);
        let c_chk = self.asm.ld_loc(c_slot);
        let zero = self.asm.alloc_node(Const::I32(0));
        let empty = self.asm.alloc_node(CILNode::BinOp(c_chk, zero, BinOp::Eq));
        let bad = self.block();
        let ok = self.block();
        self.branch(empty, bad, ok);

        self.current = Some(bad);
        let err = self.py_int_list_call("PopEmpty", &[], OBJ, vec![]);
        self.fail_with(err, flow);

        self.current = Some(ok);
        let c_cur = self.asm.ld_loc(c_slot);
        let one = self.asm.alloc_node(Const::I32(1));
        let last_node = self.asm.alloc_node(CILNode::BinOp(c_cur, one, BinOp::Sub));
        let last_slot = self.save_as(last_node, i32_ty);
        let last_for_cnt = self.asm.ld_loc(last_slot);
        let st_cnt = self
            .asm
            .set_field(self.fields.py_int_list_count, list.node, last_for_cnt);
        self.push(st_cnt);
        let arr = self.asm.ld_field(list.node, self.fields.py_int_list_small);
        let last_for_elem = self.asm.ld_loc(last_slot);
        let elem = self.asm.alloc_node(CILNode::LdElem {
            array: arr,
            index: last_for_elem,
            elem: self.fields.i64_interned,
        });
        Value::deferred(elem, I64)
    }

    /// Direct inline `PyIntList.count` load as `I64` (valid in both normal and spec modes).
    pub(super) fn inline_int_list_len_val(&mut self, receiver: Value) -> Value {
        if let ValueKind::Local(slot) = receiver.kind
            && let Some(s) = self.hoisted_int_lists.get(&slot).and_then(|h| h.cnt64_slot)
        {
            return self.temp_value(s);
        }
        let count_i32 = self
            .asm
            .ld_field(receiver.node, self.fields.py_int_list_count);
        let count_i64 = self
            .asm
            .int_cast(count_i32, cilly::Int::I64, ExtendKind::SignExtend);
        Value::deferred(count_i64, I64)
    }

    /// Direct inline `PyIntList.count != 0` as `Type::Bool` (valid in both normal and spec modes).
    pub(super) fn inline_int_list_bool_val(&mut self, receiver: Value) -> Node {
        let count_i32 = if let ValueKind::Local(slot) = receiver.kind
            && let Some(s) = self.hoisted_int_lists.get(&slot).and_then(|h| h.cnt32_slot)
        {
            self.asm.ld_loc(s)
        } else {
            self.asm
                .ld_field(receiver.node, self.fields.py_int_list_count)
        };
        let zero = self.asm.alloc_node(Const::I32(0));
        self.asm
            .alloc_node(CILNode::BinOp(count_i32, zero, BinOp::Gt))
    }

    /// Call another function directly via its speculative `I64` clone when available.
    pub(super) fn spec_call(
        &mut self,
        index: usize,
        values: &[Value],
        flow: Flow,
    ) -> Option<Value> {
        let plan = self.spec_plans.get(index)?.as_ref()?;
        let mut args: Vec<Node> = values
            .iter()
            .zip(&plan.spec_params)
            .map(|(&v, &ty)| self.value_as(v, ty))
            .collect();
        let out_slot = if plan.has_out_result {
            let s = self.slot(plan.spec_ret_val_ty);
            args.push(self.asm.alloc_node(CILNode::LdLocA(s)));
            Some(s)
        } else {
            None
        };
        if !plan.can_fail && !plan.has_deopt {
            if plan.spec_method_ret == Type::Void {
                let call = self.asm.alloc_root(CILRoot::call(plan.spec_ref, args));
                self.push(call);
                return Some(Value::pure(self.none(), OBJ));
            }
            let n = self.asm.alloc_node(CILNode::call(plan.spec_ref, args));
            return Some(Value::deferred(n, plan.spec_ret_val_ty));
        }
        if !plan.can_fail && plan.has_deopt {
            let ok = self.asm.alloc_node(CILNode::call(plan.spec_ref, args));
            self.spec_deopt_unless(ok);
            return Some(if let Some(slot) = out_slot {
                self.temp_value(slot)
            } else {
                Value::pure(self.none(), OBJ)
            });
        }
        // plan.can_fail == true
        let status = self.asm.alloc_node(CILNode::call(plan.spec_ref, args));
        let status_slot = self.save(status);
        let st_load = self.asm.ld_loc(status_slot);
        let null = self.none();
        let is_ok = self
            .asm
            .alloc_node(CILNode::BinOp(st_load, null, BinOp::Eq));
        let ok_bb = self.block();
        let err_bb = self.block();
        self.branch(is_ok, ok_bb, err_bb);

        self.current = Some(err_bb);
        if plan.has_deopt {
            let st_load2 = self.asm.ld_loc(status_slot);
            let sentinel = self
                .asm
                .alloc_node(CILNode::LdStaticField(self.fields.deopt_sentinel));
            let is_deopt = self
                .asm
                .alloc_node(CILNode::BinOp(st_load2, sentinel, BinOp::Eq));
            let fail_bb = self.block();
            let deopt = self.spec_deopt_target();
            self.branch(is_deopt, deopt, fail_bb);
            self.current = Some(fail_bb);
        }
        self.fail_from(status_slot, flow);

        self.current = Some(ok_bb);
        Some(if let Some(slot) = out_slot {
            self.temp_value(slot)
        } else {
            Value::pure(self.none(), OBJ)
        })
    }

    fn materialize_if_needed(&mut self, value: Value) -> Value {
        match value.kind {
            ValueKind::Pure | ValueKind::Temp(_) | ValueKind::Local(_) => value,
            ValueKind::Deferred => self.materialize(value),
        }
    }
}

pub(super) fn is_nonneg_expr(expr: Option<&Expr>, ranges: &crate::ranges::RangeFacts<'_>) -> bool {
    let Some(e) = expr else { return false };
    const_i64(Some(e)).is_some_and(|c| c >= 0) || ranges.integer(e).is_some_and(|r| r.min >= 0)
}

pub(super) fn expr_list_needs_small_check(
    expr: &Expr,
    spec_plans: &[Option<SpecFunctionInfo>],
) -> bool {
    match &expr.kind {
        E::Local(_) | E::List(_) | E::Present(_) | E::Unwrap(_) | E::Bind(..) => false,
        E::Scope { value, .. } => expr_list_needs_small_check(value, spec_plans),
        E::Conditional(_, a, b) => {
            expr_list_needs_small_check(a, spec_plans) || expr_list_needs_small_check(b, spec_plans)
        }
        E::Call(callee, _) => spec_plans.get(*callee).and_then(Option::as_ref).is_none(),
        E::Binary(ir::Binary::Multiply, a, b, ..)
            if a.ty == ir::Type::ListInt && b.ty == ir::Type::Int =>
        {
            expr_list_needs_small_check(a, spec_plans)
        }
        E::Binary(ir::Binary::Multiply, a, b, ..)
            if a.ty == ir::Type::Int && b.ty == ir::Type::ListInt =>
        {
            expr_list_needs_small_check(b, spec_plans)
        }
        E::Builtin(b, args) => match b {
            Builtin::Repeat | Builtin::ListExtendBuffer | Builtin::StringIntList(_) => false,
            Builtin::Slice => !args.first().is_some_and(|a| a.ty == ir::Type::ListInt),
            _ => true,
        },
        _ => true,
    }
}

impl<'a> Body<'a> {
    /// Mode-aware inline check: in `spec_mode`, checked arithmetic and unchecked
    /// `PyInt`/`PyIntList` reads emit overflow/deopt branches, so deferred values
    /// must be spilled before evaluating them.
    pub(super) fn is_inline_expr_in_mode(&self, expr: &Expr) -> bool {
        if !self.spec_mode {
            return is_inline_expr(expr);
        }
        let inner = expr;
        match &inner.kind {
            E::Int(n) => n.parse::<i64>().is_ok(),
            E::Bool(_) | E::Str(_) | E::Bytes(_) | E::None | E::Local(_) => true,
            E::Present(x) | E::Unwrap(x) => self.is_inline_expr_in_mode(x),
            E::Unary(ast::UnaryOp::Not | ast::UnaryOp::Invert | ast::UnaryOp::UAdd, x) => {
                self.is_inline_expr_in_mode(x)
            }
            E::Unary(ast::UnaryOp::USub, x) => {
                const_i64(Some(inner)).is_some()
                    || (self.ranges.integer(expr).is_some() && self.is_inline_expr_in_mode(x))
            }
            E::Binary(ir::Binary::BitAnd | ir::Binary::BitOr | ir::Binary::BitXor, a, b, ..) => {
                self.is_inline_expr_in_mode(a) && self.is_inline_expr_in_mode(b)
            }
            E::Binary(ir::Binary::Add | ir::Binary::Subtract | ir::Binary::Multiply, a, b, ..) => {
                a.ty == ir::Type::Int
                    && b.ty == ir::Type::Int
                    && self.ranges.integer(expr).is_some()
                    && self.is_inline_expr_in_mode(a)
                    && self.is_inline_expr_in_mode(b)
            }
            E::Compare(args, ops) if ops.len() == 1 => {
                args.iter().all(|a| self.is_inline_expr_in_mode(a))
            }
            E::Builtin(b, args) => {
                args.iter().all(|a| self.is_inline_expr_in_mode(a))
                    && match b {
                        Builtin::Len
                        | Builtin::Bool
                        | Builtin::IsNone
                        | Builtin::IntBounded { .. } => true,
                        Builtin::SequenceGetInBounds | Builtin::ListGetBoundedInBounds { .. } => {
                            args.first().is_some_and(|a| a.ty == ir::Type::ListInt)
                        }
                        _ => false,
                    }
            }
            _ => false,
        }
    }
}
