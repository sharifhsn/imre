//! Statement, loop, item/field assignment, and try/except lowering.
use super::*;

impl<'a> Body<'a> {
    pub(super) fn clear(&mut self, slots: &[usize]) {
        for &i in slots {
            let ty = self.local_type(i as u32);
            if ty == OBJ {
                let n = self.none();
                self.store(i as u32, n);
            } else if ty == Type::PlatformString {
                let n = self.asm.alloc_node(Const::Null(self.types.string_ref));
                self.store(i as u32, n);
            } else if let Type::ClassRef(cref) = ty
                && !self.asm[cref].is_valuetype()
            {
                let n = self.asm.alloc_node(Const::Null(cref));
                self.store(i as u32, n);
            } else if ty == Type::Bool {
                let value = self.asm.alloc_node(Const::Bool(false));
                self.store(i as u32, value);
            } else if ty == I64 {
                let value = self.asm.alloc_node(Const::I64(0));
                self.store(i as u32, value);
            } else {
                let addr = self.asm.alloc_node(CILNode::LdLocA(i as u32));
                let ty = self.asm.alloc_type(ty);
                let clear = self.asm.init_obj(addr, ty);
                self.push(clear);
            }
            self.set_assigned(i, false);
        }
    }
    pub(super) fn suite(&mut self, ss: &[S], flow: Flow) -> Result<()> {
        for s in ss {
            if self.current.is_none() {
                break;
            }
            self.stmt(s, flow)?;
        }
        Ok(())
    }
    pub(super) fn emit_set_item(
        &mut self,
        table_ty: ir::Type,
        tbl: Value,
        idx: Value,
        key_expr: Option<&Expr>,
        val: Value,
        flow: Flow,
    ) {
        let py_int_list = self.py_int_list_type();
        if tbl.ty == py_int_list || table_ty == ir::Type::ListInt {
            if self.spec_mode && idx.ty == I64 && val.ty == I64 {
                let nonneg = is_nonneg_expr(key_expr, &self.ranges);
                let is_zero = const_i64(key_expr) == Some(0);
                self.spec_set_int_list(tbl, idx, val, nonneg, is_zero, flow);
                return;
            }
            let py_int = self.py_int_type();
            let list = self.value_as(tbl, py_int_list);
            let ok = if idx.ty == I64 && val.ty == I64 {
                self.py_int_list_call(
                    "TrySetSmallInt64",
                    &[py_int_list, I64, I64],
                    Type::Bool,
                    vec![list, idx.node, val.node],
                )
            } else if idx.ty == I64 {
                let value = self.value_as(val, py_int);
                self.py_int_list_call(
                    "TrySetSmall",
                    &[py_int_list, I64, py_int],
                    Type::Bool,
                    vec![list, idx.node, value],
                )
            } else if val.ty == I64 {
                let key = self.value_as(idx, py_int);
                self.py_int_list_call(
                    "TrySetPyIntInt64",
                    &[py_int_list, py_int, I64],
                    Type::Bool,
                    vec![list, key, val.node],
                )
            } else {
                let key = self.value_as(idx, py_int);
                let value = self.value_as(val, py_int);
                self.py_int_list_call(
                    "TrySetPyInt",
                    &[py_int_list, py_int, py_int],
                    Type::Bool,
                    vec![list, key, value],
                )
            };
            let bad = self.block();
            let done = self.block();
            self.branch(ok, done, bad);
            self.current = Some(bad);
            let err = self.py_int_list_call("AssignIndexOutOfRange", &[], OBJ, vec![]);
            self.fail_with(err, flow);
            self.current = Some(done);
            return;
        }
        let obj_list = self.obj_list_type();
        if tbl.ty == obj_list || matches!(table_ty, ir::Type::List(_)) {
            let list = self.value_as(tbl, obj_list);
            let value = self.value_as(val, OBJ);
            let status = if idx.ty == I64 {
                self.raw(
                    "ListSetSmallItem",
                    &[obj_list, I64, OBJ],
                    OBJ,
                    vec![list, idx.node, value],
                )
            } else {
                let py_int = self.py_int_type();
                let key = self.value_as(idx, py_int);
                self.raw(
                    "ListSetAtItem",
                    &[obj_list, py_int, OBJ],
                    OBJ,
                    vec![list, key, value],
                )
            };
            self.checked_null_ok(status, flow);
            return;
        }
        let receiver = self.value_as(tbl, OBJ);
        let value = self.value_as(val, OBJ);
        let status = if idx.ty == I64 {
            self.raw(
                "SetSmallItem",
                &[OBJ, I64, OBJ],
                OBJ,
                vec![receiver, idx.node, value],
            )
        } else if idx.ty == self.py_int_type() {
            let py_int = self.py_int_type();
            self.raw(
                "SetAtItem",
                &[OBJ, py_int, OBJ],
                OBJ,
                vec![receiver, idx.node, value],
            )
        } else {
            let key = self.value_as(idx, OBJ);
            self.raw("SetItem", &[OBJ, OBJ, OBJ], OBJ, vec![receiver, key, value])
        };
        self.checked_null_ok(status, flow);
    }
    /// Statements with conditional or looping control flow forget local-assignment facts
    /// learned inside them, so loop hoists only trust assignments dominating the loop.
    pub(super) fn stmt(&mut self, s: &S, flow: Flow) -> Result<()> {
        if matches!(
            s,
            S::If(..) | S::For { .. } | S::While(..) | S::Try { .. }
        ) {
            let saved = self.definitely_assigned.clone();
            let r = self.stmt_inner(s, flow);
            self.definitely_assigned = saved;
            r
        } else {
            self.stmt_inner(s, flow)
        }
    }
    fn stmt_inner(&mut self, s: &S, flow: Flow) -> Result<()> {
        match s {
            S::Position(..) => {}
            S::Clear(i) => self.clear(&[*i]),
            S::Move(to, from) => {
                self.copy(*to as u32, *from as u32);
                if to != from {
                    self.clear(&[*from])
                }
                self.mark_assigned(*to);
            }
            S::Assign(i, x) => {
                let v = self.eval(x, flow)?;
                self.store_value(*i as u32, v);
                self.mark_assigned(*i);
            }
            S::Scope { body, clear } => {
                self.suite(body, flow)?;
                if self.current.is_some() {
                    self.clear(clear)
                }
            }
            S::SetItem(order, table, key, value) => {
                // Evaluate in Python order: Assignment evaluates RHS first, Display evaluates receiver first.
                let ordered_exprs: [&Expr; 3] = match order {
                    ir::ItemOrder::Assignment => [value, table, key],
                    ir::ItemOrder::Display => [table, key, value],
                };
                let mut evaluated = Vec::with_capacity(3);
                for (i, expr) in ordered_exprs.iter().enumerate() {
                    let mut val = self.eval(expr, flow)?;
                    let rest = &ordered_exprs[i + 1..];
                    let needs_spill = match val.kind {
                        ValueKind::Pure | ValueKind::Temp(_) => false,
                        ValueKind::Local(_) => rest.iter().any(|e| expr_mutates_local(e)),
                        ValueKind::Deferred => {
                            rest.iter().any(|next| !self.is_inline_expr_in_mode(next))
                        }
                    };
                    if needs_spill {
                        val = self.materialize(val);
                    }
                    evaluated.push(val);
                }
                if matches!(order, ir::ItemOrder::Assignment) {
                    for val in &mut evaluated {
                        if val.kind == ValueKind::Deferred {
                            *val = self.materialize(*val);
                        }
                    }
                }
                let (tbl, idx, val) = match order {
                    ir::ItemOrder::Assignment => (evaluated[1], evaluated[2], evaluated[0]),
                    ir::ItemOrder::Display => (evaluated[0], evaluated[1], evaluated[2]),
                };
                if self.is_str_int_dict(table.ty) || tbl.ty == self.str_int_map_type() {
                    self.emit_str_int_set(tbl, idx, val);
                } else if tbl.ty == self.py_dict_type() {
                    let py_dict = self.py_dict_type();
                    let k = self.value_as(idx, OBJ);
                    let v = self.value_as(val, OBJ);
                    self.py_dict_call_void("SetObj", &[py_dict, OBJ, OBJ], vec![tbl.node, k, v]);
                } else if matches!(table.ty, ir::Type::Dict(_)) {
                    let args = self.value_nodes(&[tbl, idx, val]);
                    self.call_void("DictSetVoid", &[OBJ, OBJ, OBJ], args);
                } else {
                    self.emit_set_item(table.ty, tbl, idx, Some(key), val, flow);
                }
            }
            S::AugmentItem(table, key, update, rhs) => {
                let ir::ItemUpdate::Fixed(op) = *update else {
                    return Err("unsupported protocol item augmentation".into());
                };
                let element_ty = self
                    .module
                    .types
                    .indexed_element(table.ty)
                    .or_else(|| self.module.types.mapping(table.ty).map(|(_, value)| value))
                    .ok_or_else(|| format!("augmented item on {:?}", table.ty))?;
                if self.is_str_int_dict(table.ty)
                    && element_ty == ir::Type::Int
                    && rhs.ty == ir::Type::Int
                    && op == ir::Binary::Add
                    && is_inline_expr(rhs)
                {
                    let [tbl, k] = self.eval_pair(table, key, flow)?;
                    let k = self.materialize(k);
                    let right = self.eval(rhs, flow)?;
                    let sim_ty = self.str_int_map_type();
                    let map_node = self.value_as(tbl, sim_ty);
                    let key_str = self.value_as(k, Type::PlatformString);
                    let ok = if right.ty == I64 {
                        self.str_int_map_call(
                            "TryAddInt64",
                            &[sim_ty, Type::PlatformString, I64],
                            Type::Bool,
                            vec![map_node, key_str, right.node],
                        )
                    } else {
                        let py_int = self.py_int_type();
                        let delta = self.value_as(right, py_int);
                        self.str_int_map_call(
                            "TryAddPyInt",
                            &[sim_ty, Type::PlatformString, py_int],
                            Type::Bool,
                            vec![map_node, key_str, delta],
                        )
                    };
                    let bad = self.block();
                    let done = self.block();
                    self.branch(ok, done, bad);
                    self.current = Some(bad);
                    let key_err = self.value_as(k, Type::PlatformString);
                    let err =
                        self.str_int_map_call("KeyError", &[Type::PlatformString], OBJ, vec![key_err]);
                    self.fail_with(err, flow);
                    self.current = Some(done);
                    return Ok(());
                }
                if matches!(table.ty, ir::Type::Dict(_))
                    && element_ty == ir::Type::Int
                    && rhs.ty == ir::Type::Int
                    && op == ir::Binary::Add
                    && self.is_inline_expr_in_mode(rhs)
                {
                    let [tbl, k] = self.eval_pair(table, key, flow)?;
                    let right = self.eval(rhs, flow)?;
                    let tbl_node = self.value_as(tbl, OBJ);
                    let k_node = self.value_as(k, OBJ);
                    let status = if right.ty == I64 {
                        self.raw(
                            "DictAddInt64",
                            &[OBJ, OBJ, I64],
                            OBJ,
                            vec![tbl_node, k_node, right.node],
                        )
                    } else {
                        let py_int = self.py_int_type();
                        let delta = self.value_as(right, py_int);
                        self.raw(
                            "DictAddInt",
                            &[OBJ, OBJ, py_int],
                            OBJ,
                            vec![tbl_node, k_node, delta],
                        )
                    };
                    self.checked_null_ok(status, flow);
                    return Ok(());
                }
                let [tbl, k] = self.eval_pair(table, key, flow)?;
                let tbl = self.materialize(tbl);
                let k = self.materialize(k);
                let old = if self.is_str_int_dict(table.ty) || tbl.ty == self.str_int_map_type() {
                    let v = self.get_str_int_map(tbl, k, false, flow);
                    if self.spec_mode && element_ty == ir::Type::Int {
                        self.spec_unbox_int(v)
                    } else {
                        v
                    }
                } else if matches!(table.ty, ir::Type::Dict(_)) {
                    let v = self.op("DictGet", &[tbl, k], flow);
                    if self.spec_mode && element_ty == ir::Type::Int {
                        self.spec_unbox_int(v)
                    } else {
                        v
                    }
                } else if table.ty == ir::Type::ListInt || tbl.ty == self.py_int_list_type() {
                    self.get_int_list_expr(tbl, k, Some(key), false, flow)
                } else {
                    let v = self.get(tbl, k, flow);
                    if self.spec_mode && element_ty == ir::Type::Int {
                        self.spec_unbox_int(v)
                    } else {
                        v
                    }
                };
                let old = if self.is_inline_expr_in_mode(rhs) {
                    old
                } else {
                    self.materialize(old)
                };
                let right = self.eval(rhs, flow)?;
                let updated = self.binary_op(
                    op,
                    None,
                    element_ty,
                    old,
                    Some(rhs),
                    rhs.ty,
                    right,
                    false,
                    flow,
                )?;
                if self.is_str_int_dict(table.ty) || tbl.ty == self.str_int_map_type() {
                    self.emit_str_int_set(tbl, k, updated);
                } else if matches!(table.ty, ir::Type::Dict(_)) {
                    let args = self.value_nodes(&[tbl, k, updated]);
                    self.call_void("DictSetVoid", &[OBJ, OBJ, OBJ], args);
                } else {
                    self.emit_set_item(table.ty, tbl, k, Some(key), updated, flow);
                }
            }
            S::SetField(obj, f, value) => {
                let ir::Type::Class(class) = obj.ty else {
                    return Err(format!("field on {:?}", obj.ty));
                };
                let mut v = self.eval(value, flow)?;
                // Python evaluates the RHS before the receiver, while SetField/SetFieldAt
                // pushes the receiver before the RHS. Materialize a deferred RHS
                // unless the receiver is a plain local read.
                let needs_spill = match v.kind {
                    ValueKind::Pure | ValueKind::Temp(_) => false,
                    ValueKind::Local(_) => expr_mutates_local(obj),
                    ValueKind::Deferred => !matches!(obj.without_location().kind, E::Local(_)),
                };
                if needs_spill {
                    v = self.materialize(v);
                }
                let o = self.eval(obj, flow)?;
                if let Some(rec) = self.record_classes.get(class).and_then(Option::as_ref) {
                    let slot = f.slot();
                    let field = rec.fields[slot];
                    let field_ty = rec.field_types[slot];
                    let rec_ty = Type::ClassRef(rec.class_ref);
                    if rec.raw_int[slot] {
                        let instance = rec.instance;
                        let o = if o.kind == ValueKind::Deferred { self.materialize(o) } else { o };
                        self.store_raw_int(instance, o, field, rec_ty, slot, v);
                    } else {
                        let object = self.value_as(o, rec_ty);
                        let val = self.value_as(v, field_ty);
                        let root = self.asm.set_field(field, object, val);
                        self.push(root);
                    }
                } else {
                    let (layout, slot) = self.class_field(obj.ty, f.slot())?;
                    let object = self.value_as(o, OBJ);
                    let value = self.value_as(v, OBJ);
                    let i32_type = Type::Int(cilly::Int::I32);
                    let result = self.raw(
                        "SetFieldAt",
                        &[OBJ, OBJ, i32_type, OBJ],
                        OBJ,
                        vec![object, layout, slot, value],
                    );
                    let pop = self.asm.alloc_root(CILRoot::Pop(result));
                    self.push(pop);
                }
            }
            S::AugmentField(obj, f, op, rhs) => {
                let ir::Type::Class(class) = obj.ty else {
                    return Err(format!("augmented field on {:?}", obj.ty));
                };
                let slot_idx = f.slot();
                let field_ir_ty = self.module.class_fields[class][slot_idx];
                if let Some(rec) = self.record_classes.get(class).and_then(Option::as_ref) {
                    let field = rec.fields[slot_idx];
                    let field_clr_ty = rec.field_types[slot_idx];
                    let raw_int = rec.raw_int[slot_idx];
                    let instance = rec.instance;
                    let rec_ty = Type::ClassRef(rec.class_ref);
                    let o = self.eval(obj, flow)?;
                    let o = self.materialize(o);
                    let mut old = if raw_int {
                        self.load_raw_int(instance, o, field, rec_ty, slot_idx, false)
                    } else {
                        let object = self.value_as(o, rec_ty);
                        let old_node = self.asm.ld_field(object, field);
                        Value::deferred(old_node, field_clr_ty)
                    };
                    if self.spec_mode && field_ir_ty == ir::Type::Int {
                        old = self.spec_unbox_int(old);
                    }
                    if !self.is_inline_expr_in_mode(rhs) {
                        old = self.materialize(old);
                    }
                    let right = self.eval(rhs, flow)?;
                    let updated = self.binary_op(
                        *op,
                        None,
                        field_ir_ty,
                        old,
                        Some(rhs),
                        rhs.ty,
                        right,
                        false,
                        flow,
                    )?;
                    if raw_int {
                        self.store_raw_int(instance, o, field, rec_ty, slot_idx, updated);
                    } else {
                        let object = self.value_as(o, rec_ty);
                        let val = self.value_as(updated, field_clr_ty);
                        let root = self.asm.set_field(field, object, val);
                        self.push(root);
                    }
                } else {
                    let (layout, slot) = self.class_field(obj.ty, slot_idx)?;
                    let o = self.eval(obj, flow)?;
                    let o = self.materialize(o);
                    let object = self.value_as(o, OBJ);
                    let i32_type = Type::Int(cilly::Int::I32);
                    let old_node = self.raw(
                        "FieldAt",
                        &[OBJ, OBJ, i32_type],
                        OBJ,
                        vec![object, layout, slot],
                    );
                    let mut old = Value::deferred(old_node, OBJ);
                    if self.spec_mode && field_ir_ty == ir::Type::Int {
                        old = self.spec_unbox_int(old);
                    }
                    if !self.is_inline_expr_in_mode(rhs) {
                        old = self.materialize(old);
                    }
                    let right = self.eval(rhs, flow)?;
                    let updated = self.binary_op(
                        *op,
                        None,
                        field_ir_ty,
                        old,
                        Some(rhs),
                        rhs.ty,
                        right,
                        false,
                        flow,
                    )?;
                    let object = self.value_as(o, OBJ);
                    let value = self.value_as(updated, OBJ);
                    let result = self.raw(
                        "SetFieldAt",
                        &[OBJ, OBJ, i32_type, OBJ],
                        OBJ,
                        vec![object, layout, slot, value],
                    );
                    let pop = self.asm.alloc_root(CILRoot::Pop(result));
                    self.push(pop);
                }
            }
            S::Return(x) => {
                let v = self.eval(x, flow)?;
                if let Some(result_slot) = self.result {
                    self.store_value(result_slot, v);
                } else {
                    self.discard(v);
                }
                self.jump(flow.ret);
            }
            S::Expr(x) => {
                if let E::Builtin(Builtin::TextWrite, args) = &x.without_location().kind
                    && let [stream_expr, text_expr] = args.as_slice()
                {
                    self.emit_discarded_text_write(stream_expr, text_expr, flow)?;
                } else {
                    let v = self.eval(x, flow)?;
                    self.discard(v);
                }
            }
            S::If(cond, yes, no) => {
                let a = self.block();
                let b = self.block();
                let done = self.block();
                self.branch_expr(cond, flow, a, b)?;
                for (id, ss) in [(a, yes), (b, no)] {
                    self.current = Some(id);
                    self.suite(ss, flow)?;
                    self.jump(done)
                }
                self.current = Some(done);
            }
            S::For {
                target,
                cursor,
                stop,
                step,
                args,
                body,
                orelse,
            } => {
                let mut a = self.eval_operands(args, flow)?;
                let explicit_step = a.len() == 3;
                if a.len() == 1 {
                    a.insert(0, self.integer("0"));
                }
                if a.len() == 2 {
                    a.push(self.integer("1"));
                }
                let [mut start, mut limit, mut increment] = <[Value; 3]>::try_from(a)
                    .map_err(|_| "invalid range arity".to_owned())?;
                let cursor_slot = *cursor as u32;
                let stop_slot = *stop as u32;
                let step_slot = *step as u32;
                let spill_limit = matches!(limit.kind, ValueKind::Deferred)
                    || limit.kind == ValueKind::Local(cursor_slot);
                let spill_inc = matches!(increment.kind, ValueKind::Deferred)
                    || increment.kind == ValueKind::Local(cursor_slot)
                    || increment.kind == ValueKind::Local(stop_slot);
                if (spill_limit || spill_inc) && start.kind == ValueKind::Deferred {
                    start = self.materialize(start);
                }
                if spill_limit {
                    limit = self.materialize(limit);
                }
                if spill_inc {
                    increment = self.materialize(increment);
                }
                self.store_value(cursor_slot, start);
                self.store_value(stop_slot, limit);
                self.store_value(step_slot, increment);
                let hoist_snapshot =
                    self.enter_loop_hoists(Some(*target), &[body.as_slice()], &[]);
                let step_sign: Option<i8> = if !explicit_step {
                    Some(1)
                } else if let Some(range) = self.ranges.integer(&args[2]) {
                    if range.min > 0 {
                        Some(1)
                    } else if range.max < 0 {
                        Some(-1)
                    } else {
                        None
                    }
                } else {
                    match const_i64(Some(&args[2])) {
                        Some(v) if v > 0 => Some(1),
                        Some(v) if v < 0 => Some(-1),
                        _ => None,
                    }
                };
                let range_proven = self.ranges.range_cursor(s).is_some();
                let native_i64 = (range_proven || self.spec_mode)
                    && self.local_type(cursor_slot) == I64
                    && self.local_type(stop_slot) == I64
                    && self.local_type(step_slot) == I64;
                let head = self.block();
                let iteration = self.block();
                let bump = self.block();
                let exhausted = self.block();
                let end = self.block();
                let pos_slot = if native_i64 {
                    if step_sign.is_none() && !range_proven {
                        let step_val = self.local_value(step_slot);
                        let non_zero = self.truth_value(step_val);
                        let ok_step = self.block();
                        let bad_step = self.block();
                        self.branch(non_zero, ok_step, bad_step);
                        self.current = Some(bad_step);
                        let err = self.raw("RangeZeroStep", &[], OBJ, vec![]);
                        self.fail_with(err, flow);
                        self.current = Some(ok_step);
                    }
                    let pos = if step_sign.is_none() {
                        let step_node = self.asm.ld_loc(step_slot);
                        let zero = self.asm.alloc_node(Const::I64(0));
                        let is_pos = self
                            .asm
                            .alloc_node(CILNode::BinOp(step_node, zero, BinOp::Gt));
                        Some(self.save_as(is_pos, Type::Bool))
                    } else {
                        None
                    };
                    self.jump(head);
                    pos
                } else {
                    if step_sign.is_none() {
                        let step_val = self.local_value(step_slot);
                        let non_zero = self.truth_value(step_val);
                        let bad_step = self.block();
                        self.branch(non_zero, head, bad_step);
                        self.current = Some(bad_step);
                        let err = self.raw("RangeZeroStep", &[], OBJ, vec![]);
                        self.fail_with(err, flow);
                    } else {
                        self.jump(head);
                    }
                    None
                };
                self.current = Some(head);
                if native_i64 {
                    match step_sign {
                        Some(1) => {
                            let cur = self.asm.ld_loc(cursor_slot);
                            let lim = self.asm.ld_loc(stop_slot);
                            let cond = self.asm.alloc_node(CILNode::BinOp(cur, lim, BinOp::Lt));
                            self.branch(cond, iteration, exhausted);
                        }
                        Some(-1) => {
                            let cur = self.asm.ld_loc(cursor_slot);
                            let lim = self.asm.ld_loc(stop_slot);
                            let cond = self.asm.alloc_node(CILNode::BinOp(cur, lim, BinOp::Gt));
                            self.branch(cond, iteration, exhausted);
                        }
                        _ => {
                            let check_pos = self.block();
                            let check_neg = self.block();
                            let is_pos = self.asm.ld_loc(pos_slot.unwrap());
                            self.branch(is_pos, check_pos, check_neg);
                            self.current = Some(check_pos);
                            let cur = self.asm.ld_loc(cursor_slot);
                            let lim = self.asm.ld_loc(stop_slot);
                            let lt = self.asm.alloc_node(CILNode::BinOp(cur, lim, BinOp::Lt));
                            self.branch(lt, iteration, exhausted);
                            self.current = Some(check_neg);
                            let cur = self.asm.ld_loc(cursor_slot);
                            let lim = self.asm.ld_loc(stop_slot);
                            let gt = self.asm.alloc_node(CILNode::BinOp(cur, lim, BinOp::Gt));
                            self.branch(gt, iteration, exhausted);
                        }
                    }
                } else {
                    let cur = self.local_value(cursor_slot);
                    let lim = self.local_value(stop_slot);
                    let cond = match step_sign {
                        Some(1) => self.integer_operator("Lt", &[cur, lim], Type::Bool),
                        Some(-1) => self.integer_operator("Gt", &[cur, lim], Type::Bool),
                        _ => {
                            let inc = self.local_value(step_slot);
                            self.integer_operator("RangeHasNext", &[cur, lim, inc], Type::Bool)
                        }
                    };
                    self.branch(cond, iteration, exhausted);
                }
                self.current = Some(iteration);
                self.copy(*target as u32, cursor_slot);
                self.suite(
                    body,
                    Flow {
                        loop_targets: Some((end, bump, exhausted)),
                        ..flow
                    },
                )?;
                self.jump(bump);
                self.current = Some(bump);
                if native_i64 {
                    let bump_safe = range_proven
                        || !explicit_step
                        || matches!(const_i64(Some(&args[2])), Some(1 | -1));
                    if bump_safe {
                        let cur = self.asm.ld_loc(cursor_slot);
                        let inc = if !explicit_step {
                            self.asm.alloc_node(Const::I64(1))
                        } else {
                            self.asm.ld_loc(step_slot)
                        };
                        let sum = self.asm.alloc_node(CILNode::BinOp(cur, inc, BinOp::Add));
                        self.store(cursor_slot, sum);
                    } else {
                        let cur_val = self.local_value(cursor_slot);
                        let inc_val = self.local_value(step_slot);
                        let sum = self.spec_checked_add(
                            cur_val,
                            None,
                            inc_val,
                            const_i64(args.get(2)),
                        );
                        self.store_value(cursor_slot, sum);
                    }
                } else if !explicit_step {
                    let cur = self.local_value(cursor_slot);
                    let next = self.integer_arithmetic("Inc", &[cur]);
                    self.store_value(cursor_slot, next);
                } else {
                    let step_args = [self.local_value(cursor_slot), self.local_value(step_slot)];
                    let sum = self.integer_arithmetic("Add", &step_args);
                    self.store_value(cursor_slot, sum);
                }
                self.jump(head);
                self.restore_loop_hoists(hoist_snapshot);
                self.current = Some(exhausted);
                self.suite(orelse, flow)?;
                self.jump(end);
                self.current = Some(end);
            }
            S::IterNext {
                kind: kind @ (ir::IterNextKind::Utf8Byte | ir::IterNextKind::CodePoint),
                iterator,
                key,
                value: None,
                ready,
            } => {
                let i32_type = Type::Int(cilly::Int::I32);
                let method = if matches!(kind, ir::IterNextKind::Utf8Byte) {
                    "NextByteValue"
                } else {
                    "NextCodePointValue"
                };
                let next = self.primitive(method, &[*iterator as u32], i32_type);
                let next = self.save_as(next, i32_type);
                let item = self.asm.ld_loc(next);
                // UTF-8 bytes and Unicode scalars are nonnegative. A negative result means exhaustion.
                let end = self.asm.alloc_node(Const::I32(-1));
                let present = self.asm.alloc_node(CILNode::BinOp(item, end, BinOp::Gt));
                let ready_val = self.convert(present, Type::Bool, self.local_type(*ready as u32));
                self.store(*ready as u32, ready_val);
                let write = self.block();
                let done = self.block();
                self.test_slot(*ready as u32, write, done);
                self.current = Some(write);
                let item = self
                    .asm
                    .int_cast(item, cilly::Int::I64, ExtendKind::ZeroExtend);
                let value = self.convert(item, I64, self.local_type(*key as u32));
                self.store(*key as u32, value);
                self.jump(done);
                self.current = Some(done);
            }
            S::IterNext {
                kind: ir::IterNextKind::String,
                iterator,
                key,
                value: None,
                ready,
            } => {
                let next = self.primitive("NextString", &[*iterator as u32], OBJ);
                let next = self.save(next);
                let item = self.asm.ld_loc(next);
                let null = self.none();
                let is_null = self.asm.alloc_node(CILNode::BinOp(item, null, BinOp::Eq));
                let present = self.invert_bool(is_null);
                let ready_val = self.convert(present, Type::Bool, self.local_type(*ready as u32));
                self.store(*ready as u32, ready_val);
                let write = self.block();
                let done = self.block();
                self.test_slot(*ready as u32, write, done);
                self.current = Some(write);
                self.copy(*key as u32, next);
                self.jump(done);
                self.current = Some(done);
            }
            S::IterNext {
                kind: ir::IterNextKind::Generic,
                iterator,
                key,
                value: None,
                ready,
            } => {
                let iter_val = self.local_value(*iterator as u32);
                let next = self.op("NextItem", &[iter_val], flow);
                let present = self.primitive_values("IsNotStop", &[next], Type::Bool);
                let ready_val = self.convert(present, Type::Bool, self.local_type(*ready as u32));
                self.store(*ready as u32, ready_val);
                let write = self.block();
                let done = self.block();
                self.test_slot(*ready as u32, write, done);
                self.current = Some(write);
                self.store_value(*key as u32, next);
                self.jump(done);
                self.current = Some(done);
            }
            S::IterNext {
                kind: ir::IterNextKind::Generic,
                iterator,
                key,
                value: Some(val_slot),
                ready,
            } => {
                let iter_val = self.local_value(*iterator as u32);
                let status = self.op("IterAdvancePair", &[iter_val], flow);
                let null = self.none();
                let is_null = self.asm.alloc_node(CILNode::BinOp(status.node, null, BinOp::Eq));
                let present = self.invert_bool(is_null);
                let ready_val = self.convert(present, Type::Bool, self.local_type(*ready as u32));
                self.store(*ready as u32, ready_val);
                let write = self.block();
                let done = self.block();
                self.test_slot(*ready as u32, write, done);
                self.current = Some(write);
                let k = if self.local_type(*key as u32) == Type::PlatformString {
                    let node = self.primitive_values(
                        "IterCurrentKeyStr",
                        &[iter_val],
                        Type::PlatformString,
                    );
                    Value::deferred(node, Type::PlatformString)
                } else {
                    self.value_op("IterCurrentKey", &[iter_val])
                };
                self.store_value(*key as u32, k);
                let val_ty = self.local_type(*val_slot as u32);
                let v = if val_ty == self.py_int_type() || val_ty == I64 {
                    let py_int = self.py_int_type();
                    let node = self.primitive_values("IterCurrentValuePyInt", &[iter_val], py_int);
                    Value::deferred(node, py_int)
                } else {
                    self.value_op("IterCurrentValue", &[iter_val])
                };
                self.store_value(*val_slot as u32, v);
                self.jump(done);
                self.current = Some(done);
            }
            S::While(cond, body, otherwise) => {
                let head = self.block();
                let body_id = self.block();
                let other = self.block();
                let end = self.block();
                let hoist_snapshot =
                    self.enter_loop_hoists(None, &[body.as_slice()], &[cond]);
                self.jump(head);
                self.current = Some(head);
                self.branch_expr(cond, flow, body_id, other)?;
                self.current = Some(body_id);
                self.suite(
                    body,
                    Flow {
                        loop_targets: Some((end, head, other)),
                        ..flow
                    },
                )?;
                self.jump(head);
                self.restore_loop_hoists(hoist_snapshot);
                self.current = Some(other);
                self.suite(otherwise, flow)?;
                self.jump(end);
                self.current = Some(end);
            }
            S::Break(_) | S::Continue(_) | S::Exhaust => {
                let (br, cont, ex) = flow.loop_targets.ok_or("loop transfer outside loop")?;
                self.jump(match s {
                    S::Break(_) => br,
                    S::Continue(_) => cont,
                    _ => ex,
                });
            }
            S::Raise(payload) => {
                let node = if let Some(r) = payload {
                    let mut e = self.eval(&r.exception, flow)?;
                    let cause = if let Some(c) = &r.cause {
                        let needs_spill = match e.kind {
                            ValueKind::Pure | ValueKind::Temp(_) => false,
                            ValueKind::Local(_) => expr_mutates_local(c),
                            ValueKind::Deferred => !self.is_inline_expr_in_mode(c),
                        };
                        if needs_spill {
                            e = self.materialize(e);
                        }
                        self.eval(c, flow)?
                    } else {
                        Value::pure(self.none(), OBJ)
                    };
                    self.primitive_values(
                        if r.cause.is_some() {
                            "RaiseFrom"
                        } else {
                            "Raise"
                        },
                        &[e, cause],
                        OBJ,
                    )
                } else {
                    let e = flow.caught.ok_or("bare raise outside handler")?;
                    self.primitive("Reraise", &[e], OBJ)
                };
                self.fail_with(node, flow);
            }
            S::Try {
                body,
                handlers,
                orelse,
                finalbody,
            } => {
                if !finalbody.is_empty() {
                    // Route every exit from the protected suite through its cleanup.
                    let normal = self.block();
                    let end = self.block();
                    let fail = self.block();
                    let ret = self.block();
                    let mut exits = vec![(normal, end), (fail, flow.fail), (ret, flow.ret)];
                    let loop_targets = flow.loop_targets.map(|(br, ct, ex)| {
                        let targets = (self.block(), self.block(), self.block());
                        exits.extend([(targets.0, br), (targets.1, ct), (targets.2, ex)]);
                        targets
                    });
                    self.try_except(
                        body,
                        handlers,
                        orelse,
                        Flow {
                            fail,
                            ret,
                            loop_targets,
                            ..flow
                        },
                    )?;
                    self.jump(normal);
                    for (from, to) in exits {
                        self.current = Some(from);
                        let pending = if from == fail {
                            self.error
                        } else if from == ret {
                            self.result
                        } else {
                            None
                        };
                        let saved = pending.map(|s| {
                            let n = self.asm.ld_loc(s);
                            self.save_as(n, self.local_type(s))
                        });
                        let caught = if from == fail {
                            let n = self.primitive("ErrorOf", &[saved.unwrap()], OBJ);
                            Some(self.save(n))
                        } else {
                            flow.caught
                        };
                        self.suite(finalbody, Flow { caught, ..flow })?;
                        if self.current.is_some() {
                            if let Some((to, from)) = pending.zip(saved) {
                                self.copy(to, from);
                            }
                            self.jump(to);
                        }
                    }
                    self.current = Some(end);
                } else {
                    self.try_except(body, handlers, orelse, flow)?;
                }
            }
            _ => {
                return Err(format!(
                    "unsupported checked statement {:?}",
                    std::mem::discriminant(s)
                ));
            }
        }
        Ok(())
    }
    pub(super) fn try_except(
        &mut self,
        body: &[S],
        handlers: &[ir::ExceptHandler],
        orelse: &[S],
        flow: Flow,
    ) -> Result<()> {
        if handlers.is_empty() {
            self.suite(body, flow)?;
            return self.suite(orelse, flow);
        }
        let dispatch = self.block();
        let done = self.block();
        self.suite(
            body,
            Flow {
                fail: dispatch,
                ..flow
            },
        )?;
        self.suite(orelse, flow)?;
        self.jump(done);
        self.current = Some(dispatch);
        let failure = self.asm.ld_loc(self.error.expect("try error slot"));
        let saved = self.save(failure);
        let n = self.primitive("ErrorOf", &[saved], OBJ);
        let error = self.save(n);
        let error_val = self.temp_value(error);
        let mut caught_all = false;
        for h in handlers {
            let handler = self.block();
            let is_any = matches!(h.matcher, ir::ExceptionMatcher::Any);
            let next = if is_any { 0 } else { self.block() };
            let kinds = match &h.matcher {
                ir::ExceptionMatcher::Any => vec![],
                ir::ExceptionMatcher::Categories(v) => v.clone(),
                ir::ExceptionMatcher::WrittenCategory(i, ..) => vec![*i],
                _ => return Err("unsupported exception matcher".into()),
            };
            for k in kinds {
                let kind = self.string_value(exception_name(k)?);
                let mismatch = self.block();
                let cond = self.primitive_values("Matches", &[error_val, kind], Type::Bool);
                self.branch(cond, handler, mismatch);
                self.current = Some(mismatch);
            }
            if is_any {
                self.jump(handler)
            } else {
                self.jump(next)
            }
            self.current = Some(handler);
            if let Some(i) = h.name {
                self.copy(i as u32, error)
            }
            self.suite(
                &h.body,
                Flow {
                    caught: Some(error),
                    ..flow
                },
            )?;
            self.jump(done);
            if is_any {
                caught_all = true;
                break;
            }
            self.current = Some(next);
        }
        if !caught_all {
            self.fail_from(saved, flow);
        }
        self.current = Some(done);
        Ok(())
    }
}
