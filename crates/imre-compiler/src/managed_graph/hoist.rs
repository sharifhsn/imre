//! Loop-invariant hoisting analysis and preheader emission for managed .NET lowering.
//!
//! Hoists provably invariant values out of `S::For` and `S::While` loops into
//! local variables before the loop header:
//! - In speculative `Int64` mode (`spec_mode`), fixed-length `PyIntList` locals
//!   (`small: long[]` and `count: int32`/`int64`) when never reassigned, resized,
//!   or aliased to any length-mutating operation/call inside the loop.
//! - Immutable `ir::Type::Bytes` (`(byte[])buf`) casts for direct `ldelem.u1` / `ldlen`.
//! - Loop-invariant `len(...)` calls on `Str`, `Bytes`, and fixed-length `List` locals.
//! - Loop-invariant `GlobalGet(i)` static field loads when no global mutation occurs.

use super::*;
use std::collections::{HashMap, HashSet};

#[derive(Clone, Copy)]
pub(super) struct HoistedIntList {
    pub(super) arr_slot: Option<Slot>,
    pub(super) cnt32_slot: Option<Slot>,
    pub(super) cnt64_slot: Option<Slot>,
}

#[derive(Clone, Copy, Default)]
struct IntListLoopUses {
    arr: bool,
    cnt32: bool,
    cnt64: bool,
}

pub(super) struct LoopHoistSnapshot {
    int_lists: Vec<(Slot, Option<HoistedIntList>)>,
}

#[derive(Default)]
pub(super) struct LocalAliasInfo {
    roots: Vec<usize>,
    group_escaped: Vec<bool>,
}

impl LocalAliasInfo {
    pub(super) fn root(&self, slot: usize) -> usize {
        self.roots.get(slot).copied().unwrap_or(slot)
    }

    pub(super) fn is_group_escaped(&self, root: usize) -> bool {
        self.group_escaped.get(root).copied().unwrap_or(true)
    }
}

pub(super) fn compute_local_aliases(f: &ir::Function, effects: &[FuncEffects]) -> LocalAliasInfo {
    let n = f.locals.len();
    let mut parent: Vec<usize> = (0..n).collect();

    fn find(parent: &mut [usize], mut x: usize) -> usize {
        while parent[x] != x {
            parent[x] = parent[parent[x]];
            x = parent[x];
        }
        x
    }

    fn union(parent: &mut [usize], a: usize, b: usize) {
        if a < parent.len() && b < parent.len() {
            let ra = find(parent, a);
            let rb = find(parent, b);
            if ra != rb {
                parent[rb] = ra;
            }
        }
    }

    let mut tmp = Vec::new();
    crate::ir::walk_statements(&f.body, &mut |stmt| match stmt {
        S::Assign(dst, rhs) => {
            tmp.clear();
            collect_value_locals(rhs, &mut tmp);
            for &src in &tmp {
                union(&mut parent, *dst, src);
            }
        }
        S::Move(dst, src) => union(&mut parent, *dst, *src),
        _ => {}
    });
    crate::ir::walk_expressions(&f.body, &mut |expr| {
        if let E::Bind(dst, rhs) = &expr.without_location().kind {
            tmp.clear();
            collect_value_locals(rhs, &mut tmp);
            for &src in &tmp {
                union(&mut parent, *dst, src);
            }
        }
    });

    let mut roots = vec![0; n];
    for (i, r) in roots.iter_mut().enumerate() {
        *r = find(&mut parent, i);
    }

    let mut group_escaped = vec![false; n];
    fn mark_expr_escaped(
        expr: &Expr,
        roots: &[usize],
        group_escaped: &mut [bool],
        tmp: &mut Vec<usize>,
    ) {
        tmp.clear();
        collect_value_locals(expr, tmp);
        for &s in tmp.iter() {
            if let Some(&r) = roots.get(s) {
                group_escaped[r] = true;
            }
        }
    }

    for &p in &f.params {
        if let Some(&r) = roots.get(p) {
            group_escaped[r] = true;
        }
    }

    crate::ir::walk_statements(&f.body, &mut |stmt| match stmt {
        S::Assign(dst, rhs) => {
            if !is_primitive_ir_ty_hoist(f.locals[*dst])
                && !expr_allocates_fresh(rhs)
                && let Some(&r) = roots.get(*dst)
            {
                group_escaped[r] = true;
            }
        }
        S::IterNext { key, value, .. } => {
            if let Some(&r) = roots.get(*key) {
                group_escaped[r] = true;
            }
            if let Some(v) = value
                && let Some(&r) = roots.get(*v)
            {
                group_escaped[r] = true;
            }
        }
        S::SetItem(_, _, _, val) | S::SetField(_, _, val) | S::Return(val) => {
            if !is_primitive_ir_ty_hoist(val.ty) {
                mark_expr_escaped(val, &roots, &mut group_escaped, &mut tmp);
            }
        }
        _ => {}
    });

    crate::ir::walk_expressions(&f.body, &mut |expr| match &expr.without_location().kind {
        E::Bind(dst, rhs) => {
            if !is_primitive_ir_ty_hoist(f.locals[*dst])
                && !expr_allocates_fresh(rhs)
                && let Some(&r) = roots.get(*dst)
            {
                group_escaped[r] = true;
            }
        }
        E::List(xs) | E::Tuple(xs) | E::Set { values: xs, .. } => {
            for x in xs {
                if !is_primitive_ir_ty_hoist(x.ty) {
                    mark_expr_escaped(x, &roots, &mut group_escaped, &mut tmp);
                }
            }
        }
        E::Dict(entries) => {
            for e in entries {
                if !is_primitive_ir_ty_hoist(e.value.ty) {
                    mark_expr_escaped(&e.value, &roots, &mut group_escaped, &mut tmp);
                }
            }
        }
        E::Builtin(Builtin::GlobalSet(_), args) => {
            if let Some(a0) = args.first() {
                mark_expr_escaped(a0, &roots, &mut group_escaped, &mut tmp);
            }
        }
        E::Builtin(b, args) if builtin_mutates_container(b) => {
            for arg in args.iter().skip(1) {
                if !is_primitive_ir_ty_hoist(arg.ty) {
                    mark_expr_escaped(arg, &roots, &mut group_escaped, &mut tmp);
                }
            }
        }
        E::Call(callee, args) => {
            for (param_idx, &val_idx) in args.order.iter().enumerate() {
                let escapes = effects
                    .get(*callee)
                    .and_then(|ce| ce.escapes_param.get(param_idx).copied())
                    .unwrap_or(true);
                if escapes
                    && let Some(arg) = args.values.get(val_idx)
                    && !is_primitive_ir_ty_hoist(arg.ty)
                {
                    mark_expr_escaped(arg, &roots, &mut group_escaped, &mut tmp);
                }
            }
        }
        E::Construct { initializer, args } => {
            for (param_idx, &val_idx) in args.order.iter().enumerate() {
                let escapes = effects
                    .get(*initializer)
                    .and_then(|ce| ce.escapes_param.get(param_idx + 1).copied())
                    .unwrap_or(true);
                if escapes
                    && let Some(arg) = args.values.get(val_idx)
                    && !is_primitive_ir_ty_hoist(arg.ty)
                {
                    mark_expr_escaped(arg, &roots, &mut group_escaped, &mut tmp);
                }
            }
        }
        _ => {}
    });

    LocalAliasInfo {
        roots,
        group_escaped,
    }
}

fn is_primitive_ir_ty_hoist(ty: ir::Type) -> bool {
    matches!(
        ty,
        ir::Type::Int | ir::Type::Bool | ir::Type::Str | ir::Type::Bytes | ir::Type::None
    )
}

fn collect_value_locals(expr: &Expr, out: &mut Vec<usize>) {
    match &expr.without_location().kind {
        E::Local(slot) => out.push(*slot),
        E::Present(x) | E::Unwrap(x) | E::Bind(_, x) => collect_value_locals(x, out),
        E::Scope { value, .. } => collect_value_locals(value, out),
        E::Conditional(_, a, b) => {
            collect_value_locals(a, out);
            collect_value_locals(b, out);
        }
        E::Boolean(_, xs) => {
            for x in xs {
                collect_value_locals(x, out);
            }
        }
        E::BooleanValue(_, l, r, _) => {
            collect_value_locals(l, out);
            collect_value_locals(r, out);
        }
        E::Builtin(Builtin::UnionInject | Builtin::UnionProject, args) if args.len() == 1 => {
            collect_value_locals(&args[0], out);
        }
        _ => {}
    }
}

fn expr_allocates_fresh(expr: &Expr) -> bool {
    match &expr.without_location().kind {
        E::Local(_) => true,
        E::Present(x) | E::Unwrap(x) | E::Bind(_, x) => expr_allocates_fresh(x),
        E::Scope { value, .. } => expr_allocates_fresh(value),
        E::Conditional(_, a, b) => expr_allocates_fresh(a) && expr_allocates_fresh(b),
        E::List(_) | E::Tuple(_) | E::Dict(_) | E::Set { .. } | E::Construct { .. } => true,
        E::Binary(ir::Binary::Multiply, a, b) => {
            (a.ty == ir::Type::ListInt && b.ty == ir::Type::Int)
                || (a.ty == ir::Type::Int && b.ty == ir::Type::ListInt)
        }
        E::Builtin(b, _) => matches!(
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
                | Builtin::DictCopy
        ),
        _ => false,
    }
}

fn builtin_mutates_container(b: &Builtin) -> bool {
    matches!(
        b,
        Builtin::Append
            | Builtin::Pop
            | Builtin::ListExtendSnapshot
            | Builtin::ByteArrayAppend
            | Builtin::ByteArrayExtend
            | Builtin::ByteArrayReverse
            | Builtin::DictSetDefault
            | Builtin::DictClear
            | Builtin::DictUpdate
            | Builtin::DictPop
            | Builtin::SetAdd
            | Builtin::SetDiscard
    )
}

fn builtin_mutates_list_length(b: &Builtin) -> bool {
    matches!(
        b,
        Builtin::Append | Builtin::Pop | Builtin::ListExtendSnapshot | Builtin::ListExtendUnhinted
    )
}

pub(super) fn unwrap_local_slot(expr: &Expr) -> Option<usize> {
    match &expr.without_location().kind {
        E::Local(slot) => Some(*slot),
        E::Present(inner) | E::Unwrap(inner) => unwrap_local_slot(inner),
        _ => None,
    }
}

pub(super) fn suite_cleared_or_moved_from(suites: &[&[S]], out: &mut HashSet<usize>) {
    for &ss in suites {
        crate::ir::walk_statements(ss, &mut |stmt| match stmt {
            S::Clear(slot) | S::Move(_, slot) => {
                out.insert(*slot);
            }
            S::Scope { clear, .. } => {
                out.extend(clear.iter().copied());
            }
            _ => {}
        });
    }
}

struct LoopScanState<'a> {
    aliases: &'a LocalAliasInfo,
    func_effects: &'a [FuncEffects],
    spec_mode: bool,
    written_slots: HashSet<usize>,
    list_len_mutated_groups: HashSet<usize>,
    unknown_list_len_mutation: bool,
    call_mutated_groups: HashSet<usize>,
    call_mutates_any_escaped: bool,
    global_written: HashSet<usize>,
    any_global_effect: bool,
    int_list_uses: HashMap<usize, IntListLoopUses>,
    bytes_uses: HashSet<usize>,
    len_candidates: HashSet<usize>,
    global_uses: HashSet<usize>,
    tmp_locals: Vec<usize>,
}

impl<'a> LoopScanState<'a> {
    fn visit_stmt(&mut self, stmt: &S) {
        match stmt {
            S::Assign(dst, _) | S::Clear(dst) => {
                self.written_slots.insert(*dst);
            }
            S::Move(dst, src) => {
                self.written_slots.insert(*dst);
                self.written_slots.insert(*src);
            }
            S::Scope { clear, .. } => {
                self.written_slots.extend(clear.iter().copied());
            }
            S::For { target, .. } => {
                self.written_slots.insert(*target);
            }
            S::IterNext {
                key, value, ready, ..
            } => {
                self.written_slots.insert(*key);
                if let Some(v) = value {
                    self.written_slots.insert(*v);
                }
                self.written_slots.insert(*ready);
            }
            S::SetItem(_, tbl, key, _) | S::AugmentItem(tbl, key, _, _) => {
                if self.spec_mode
                    && tbl.ty == ir::Type::ListInt
                    && let Some(s) = unwrap_local_slot(tbl)
                {
                    let entry = self.int_list_uses.entry(s).or_default();
                    entry.arr = true;
                    if const_i64(Some(key)) == Some(0) {
                        entry.cnt32 = true;
                    } else {
                        entry.cnt64 = true;
                    }
                }
            }
            S::If(cond, _, _) | S::While(cond, _, _) => {
                if self.spec_mode
                    && cond.ty == ir::Type::ListInt
                    && let Some(s) = unwrap_local_slot(cond)
                {
                    self.int_list_uses.entry(s).or_default().cnt32 = true;
                }
            }
            _ => {}
        }
    }

    fn visit_expr(&mut self, expr: &Expr) {
        match &expr.without_location().kind {
            E::Bind(dst, _) => {
                self.written_slots.insert(*dst);
            }
            E::Unary(ast::UnaryOp::Not, inner) => {
                if self.spec_mode
                    && inner.ty == ir::Type::ListInt
                    && let Some(s) = unwrap_local_slot(inner)
                {
                    self.int_list_uses.entry(s).or_default().cnt32 = true;
                }
            }
            E::Boolean(_, xs) => {
                for x in xs {
                    if self.spec_mode
                        && x.ty == ir::Type::ListInt
                        && let Some(s) = unwrap_local_slot(x)
                    {
                        self.int_list_uses.entry(s).or_default().cnt32 = true;
                    }
                }
            }
            E::BooleanValue(_, l, r, _) => {
                for x in [l.as_ref(), r.as_ref()] {
                    if self.spec_mode
                        && x.ty == ir::Type::ListInt
                        && let Some(s) = unwrap_local_slot(x)
                    {
                        self.int_list_uses.entry(s).or_default().cnt32 = true;
                    }
                }
            }
            E::Call(callee, args) => {
                if let Some(ce) = self.func_effects.get(*callee) {
                    if ce.has_global_effect {
                        self.any_global_effect = true;
                        self.call_mutates_any_escaped = true;
                    }
                    for (param_idx, &val_idx) in args.order.iter().enumerate() {
                        let mutates = ce.mutates_param.get(param_idx).copied().unwrap_or(true);
                        if mutates {
                            if let Some(arg) = args.values.get(val_idx) {
                                self.tmp_locals.clear();
                                collect_value_locals(arg, &mut self.tmp_locals);
                                if self.tmp_locals.is_empty() && !is_primitive_ir_ty_hoist(arg.ty) {
                                    self.call_mutates_any_escaped = true;
                                }
                                for &s in &self.tmp_locals {
                                    let g = self.aliases.root(s);
                                    self.call_mutated_groups.insert(g);
                                    if self.aliases.is_group_escaped(g) {
                                        self.call_mutates_any_escaped = true;
                                    }
                                }
                            } else {
                                self.call_mutates_any_escaped = true;
                            }
                        }
                    }
                } else {
                    self.any_global_effect = true;
                    self.call_mutates_any_escaped = true;
                }
            }
            E::Construct { initializer, args } => {
                if let Some(ce) = self.func_effects.get(*initializer) {
                    if ce.has_global_effect {
                        self.any_global_effect = true;
                        self.call_mutates_any_escaped = true;
                    }
                    for (param_idx, &val_idx) in args.order.iter().enumerate() {
                        let mutates = ce
                            .mutates_param
                            .get(param_idx + 1)
                            .copied()
                            .unwrap_or(true);
                        if mutates {
                            if let Some(arg) = args.values.get(val_idx) {
                                self.tmp_locals.clear();
                                collect_value_locals(arg, &mut self.tmp_locals);
                                for &s in &self.tmp_locals {
                                    let g = self.aliases.root(s);
                                    self.call_mutated_groups.insert(g);
                                    if self.aliases.is_group_escaped(g) {
                                        self.call_mutates_any_escaped = true;
                                    }
                                }
                            } else {
                                self.call_mutates_any_escaped = true;
                            }
                        }
                    }
                } else {
                    self.any_global_effect = true;
                    self.call_mutates_any_escaped = true;
                }
            }
            E::Builtin(b, args) => {
                if let Builtin::GlobalSet(idx) = b {
                    self.global_written.insert(*idx);
                }
                if super::spec_i64::builtin_has_global_effect_pub(b) {
                    self.any_global_effect = true;
                }
                if builtin_mutates_list_length(b) {
                    if let Some(a0) = args.first() {
                        self.tmp_locals.clear();
                        collect_value_locals(a0, &mut self.tmp_locals);
                        if self.tmp_locals.is_empty() {
                            self.unknown_list_len_mutation = true;
                        } else {
                            for &s in &self.tmp_locals {
                                let g = self.aliases.root(s);
                                self.list_len_mutated_groups.insert(g);
                                if self.aliases.is_group_escaped(g) {
                                    self.unknown_list_len_mutation = true;
                                }
                            }
                        }
                    } else {
                        self.unknown_list_len_mutation = true;
                    }
                }
                match b {
                    Builtin::GlobalGet(idx) if args.is_empty() => {
                        self.global_uses.insert(*idx);
                    }
                    Builtin::ListGet(_) | Builtin::ListGetBounded { .. } if args.len() == 2 => {
                        if self.spec_mode
                            && args[0].ty == ir::Type::ListInt
                            && let Some(s) = unwrap_local_slot(&args[0])
                        {
                            let entry = self.int_list_uses.entry(s).or_default();
                            entry.arr = true;
                            if const_i64(Some(&args[1])) == Some(0) {
                                entry.cnt32 = true;
                            } else {
                                entry.cnt64 = true;
                            }
                        }
                    }
                    Builtin::SequenceGetInBounds | Builtin::ListGetBoundedInBounds { .. }
                        if args.len() == 2 =>
                    {
                        if self.spec_mode
                            && args[0].ty == ir::Type::ListInt
                            && let Some(s) = unwrap_local_slot(&args[0])
                        {
                            self.int_list_uses.entry(s).or_default().arr = true;
                        } else if args[0].ty == ir::Type::Bytes
                            && args[1].ty == ir::Type::Int
                            && let Some(s) = unwrap_local_slot(&args[0])
                        {
                            self.bytes_uses.insert(s);
                        }
                    }
                    Builtin::BytesGet if args.len() == 2 => {
                        if args[0].ty == ir::Type::Bytes
                            && args[1].ty == ir::Type::Int
                            && let Some(s) = unwrap_local_slot(&args[0])
                        {
                            self.bytes_uses.insert(s);
                        }
                    }
                    Builtin::Len if args.len() == 1 => {
                        if let Some(s) = unwrap_local_slot(&args[0]) {
                            if self.spec_mode && args[0].ty == ir::Type::ListInt {
                                self.int_list_uses.entry(s).or_default().cnt64 = true;
                            } else if matches!(
                                args[0].ty,
                                ir::Type::Str | ir::Type::Bytes | ir::Type::List(_)
                            ) {
                                self.len_candidates.insert(s);
                            }
                        }
                    }
                    Builtin::Bool if args.len() == 1 => {
                        if self.spec_mode
                            && args[0].ty == ir::Type::ListInt
                            && let Some(s) = unwrap_local_slot(&args[0])
                        {
                            self.int_list_uses.entry(s).or_default().cnt32 = true;
                        }
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }
}

impl<'a> Body<'a> {
    pub(super) fn is_definitely_assigned(&self, slot: usize) -> bool {
        self.definitely_assigned.get(slot).copied().unwrap_or(false)
    }

    pub(super) fn set_assigned(&mut self, slot: usize, val: bool) {
        if let Some(flag) = self.definitely_assigned.get_mut(slot) {
            *flag = val;
        }
    }

    pub(super) fn mark_assigned(&mut self, slot: usize) {
        self.set_assigned(slot, true);
    }

    pub(super) fn enter_loop_hoists(
        &mut self,
        for_target: Option<usize>,
        suites: &[&[S]],
        exprs: &[&Expr],
    ) -> LoopHoistSnapshot {
        let mut snapshot = LoopHoistSnapshot {
            int_lists: Vec::new(),
        };
        if self.current.is_none() {
            return snapshot;
        }

        let aliases_owned = std::mem::take(&mut self.local_aliases);
        let mut scan = LoopScanState {
            aliases: &aliases_owned,
            func_effects: self.func_effects,
            spec_mode: self.spec_mode,
            written_slots: HashSet::new(),
            list_len_mutated_groups: HashSet::new(),
            unknown_list_len_mutation: false,
            call_mutated_groups: HashSet::new(),
            call_mutates_any_escaped: false,
            global_written: HashSet::new(),
            any_global_effect: false,
            int_list_uses: HashMap::new(),
            bytes_uses: HashSet::new(),
            len_candidates: HashSet::new(),
            global_uses: HashSet::new(),
            tmp_locals: Vec::new(),
        };
        if let Some(t) = for_target {
            scan.written_slots.insert(t);
        }

        for &ss in suites {
            crate::ir::walk_statements(ss, &mut |st| scan.visit_stmt(st));
            crate::ir::walk_expressions(ss, &mut |ex| scan.visit_expr(ex));
        }
        for &e in exprs {
            crate::ir::walk_operand_nodes(e, &mut |node, _| match node {
                crate::ir::Node::Statement(st) => scan.visit_stmt(st),
                crate::ir::Node::Expression(ex) => scan.visit_expr(ex),
            });
        }

        let aliases = &aliases_owned;
        let mut written_groups: HashSet<usize> = HashSet::new();
        for &w in &scan.written_slots {
            written_groups.insert(aliases.root(w));
        }

        // 1. Hoist invariant PyIntList small[] and count fields in spec_mode.
        if self.spec_mode {
            let mut slots: Vec<usize> = scan.int_list_uses.keys().copied().collect();
            slots.sort_unstable();
            let py_int_list = self.py_int_list_type();
            for s in slots {
                let slot = s as Slot;
                if self.hoisted_int_lists.contains_key(&slot)
                    || !self.is_definitely_assigned(s)
                    || self.local_type(slot) != py_int_list
                {
                    continue;
                }
                let g = aliases.root(s);
                if written_groups.contains(&g)
                    || scan.list_len_mutated_groups.contains(&g)
                    || scan.call_mutated_groups.contains(&g)
                    || (aliases.is_group_escaped(g)
                        && (scan.unknown_list_len_mutation || scan.call_mutates_any_escaped))
                {
                    continue;
                }
                let uses = scan.int_list_uses[&s];
                let list_node = self.asm.ld_loc(slot);
                let arr_slot = uses.arr.then(|| {
                    let arr = self.asm.ld_field(list_node, self.fields.py_int_list_small);
                    self.save_as(arr, self.fields.long_array_ty)
                });
                let cnt32_slot = (uses.cnt32 || uses.cnt64).then(|| {
                    let cnt = self.asm.ld_field(list_node, self.fields.py_int_list_count);
                    self.save_as(cnt, Type::Int(cilly::Int::I32))
                });
                let cnt64_slot = uses.cnt64.then(|| {
                    let cnt32 = self.asm.ld_loc(cnt32_slot.unwrap());
                    let cnt64 = self
                        .asm
                        .int_cast(cnt32, cilly::Int::I64, ExtendKind::SignExtend);
                    self.save_as(cnt64, I64)
                });
                let prev = self.hoisted_int_lists.insert(
                    slot,
                    HoistedIntList {
                        arr_slot,
                        cnt32_slot,
                        cnt64_slot,
                    },
                );
                snapshot.int_lists.push((slot, prev));
            }
        }

        self.local_aliases = aliases_owned;
        snapshot
    }

    pub(super) fn restore_loop_hoists(&mut self, snapshot: LoopHoistSnapshot) {
        for (slot, prev) in snapshot.int_lists {
            if let Some(old) = prev {
                self.hoisted_int_lists.insert(slot, old);
            } else {
                self.hoisted_int_lists.remove(&slot);
            }
        }
    }
}
