//! Expression lowering, integer divmod, and binary operators.
use super::*;

impl<'a> Body<'a> {
    pub(super) fn eval(&mut self, v: &Expr, flow: Flow) -> Result<Value> {
        let small = self.ranges.integer(v).is_some();
        let mut val = self.eval_inner(v, flow, small)?;
        if self.spec_mode {
            if v.ty == ir::Type::Int && val.ty != I64 {
                val = self.spec_unbox_int(val);
            } else if v.ty == ir::Type::ListInt && expr_list_needs_small_check(v, self.spec_plans) {
                val = self.spec_check_int_list(val);
            }
        }
        Ok(val)
    }
    #[allow(clippy::too_many_arguments)]
    pub(super) fn emit_int_divmod(
        &mut self,
        op: ir::Binary,
        a_expr: Option<&Expr>,
        mut a: Value,
        b_expr: Option<&Expr>,
        mut b: Value,
        small: bool,
        flow: Flow,
    ) -> Value {
        let py_int = self.py_int_type();
        let is_mod = matches!(op, ir::Binary::Modulo);
        let b_const = const_i64(b_expr);
        let b_range = b_expr.and_then(|e| self.ranges.integer(e));
        let b_nonzero =
            b_const.is_some_and(|c| c != 0) || b_range.is_some_and(|r| r.min > 0 || r.max < 0);
        let b_positive = b_const.is_some_and(|c| c > 0) || b_range.is_some_and(|r| r.min > 0);
        let a_range = a_expr.and_then(|e| self.ranges.integer(e));
        let a_nonneg =
            a_range.is_some_and(|r| r.min >= 0) || const_i64(a_expr).is_some_and(|c| c >= 0);
        let a_not_min = a_range.is_some() || const_i64(a_expr).is_some_and(|c| c != i64::MIN);

        if let Some(c) = b_const
            && c > 0
            && (c & (c - 1)) == 0
        {
            self.discard(b);
            if c == 1 {
                if is_mod {
                    self.discard(a);
                    let zero = self.asm.alloc_node(Const::I64(0));
                    return Value::pure(zero, I64);
                }
                if a.ty == I64 || a.ty == py_int {
                    return a;
                }
                let node = self.value_as(a, py_int);
                return Value::deferred(node, py_int);
            }
            let shift = c.trailing_zeros() as i32;
            let mask = c - 1;
            if a.ty == I64 {
                let result = if is_mod {
                    let mask_node = self.asm.alloc_node(Const::I64(mask));
                    self.asm
                        .alloc_node(CILNode::BinOp(a.node, mask_node, BinOp::And))
                } else {
                    let shift_node = self.asm.alloc_node(Const::I32(shift));
                    self.asm
                        .alloc_node(CILNode::BinOp(a.node, shift_node, BinOp::Shr))
                };
                return Value::deferred(result, I64);
            }
            let a_py = self.value_as(a, py_int);
            return if is_mod {
                let mask_node = self.asm.alloc_node(Const::I64(mask));
                let result =
                    self.py_int_call("ModPow2", &[py_int, I64], I64, vec![a_py, mask_node]);
                Value::deferred(result, I64)
            } else {
                let i32_type = Type::Int(cilly::Int::I32);
                let shift_node = self.asm.alloc_node(Const::I32(shift));
                let result = self.py_int_call(
                    "FloorDivPow2",
                    &[py_int, i32_type],
                    py_int,
                    vec![a_py, shift_node],
                );
                Value::deferred(result, py_int)
            };
        }

        if a.ty == I64 && b.ty == I64 {
            if !b_nonzero {
                if a.kind == ValueKind::Deferred {
                    a = self.materialize(a);
                }
                if b.kind == ValueKind::Deferred {
                    b = self.materialize(b);
                }
                let zero = self.asm.alloc_node(Const::I64(0));
                let is_zero = self.asm.alloc_node(CILNode::BinOp(b.node, zero, BinOp::Eq));
                let bad = self.block();
                let ok = self.block();
                self.branch(is_zero, bad, ok);
                self.current = Some(bad);
                let err = self.raw("ZeroDivision", &[], OBJ, vec![]);
                self.fail_with(err, flow);
                self.current = Some(ok);
            }
            if a_nonneg && b_positive {
                let binop = if is_mod { BinOp::Rem } else { BinOp::Div };
                let result = self.asm.alloc_node(CILNode::BinOp(a.node, b.node, binop));
                return Value::deferred(result, I64);
            }
            let no_min_neg1 = b_positive
                || b_range.is_some_and(|r| r.max < -1)
                || b_const.is_some_and(|c| c != -1)
                || a_not_min;
            if is_mod {
                let helper = if no_min_neg1 {
                    "ModSmallUnchecked"
                } else {
                    "ModSmallSafe"
                };
                let result = self.raw(helper, &[I64, I64], I64, vec![a.node, b.node]);
                return Value::deferred(result, I64);
            }
            if small || no_min_neg1 {
                let result = self.raw(
                    "FloorDivSmallUnchecked",
                    &[I64, I64],
                    I64,
                    vec![a.node, b.node],
                );
                return Value::deferred(result, I64);
            }
            if self.spec_mode {
                if a.kind == ValueKind::Deferred {
                    a = self.materialize(a);
                }
                if b.kind == ValueKind::Deferred {
                    b = self.materialize(b);
                }
                let min_val = self.asm.alloc_node(Const::I64(i64::MIN));
                let is_min = self
                    .asm
                    .alloc_node(CILNode::BinOp(a.node, min_val, BinOp::Eq));
                let check_b = self.block();
                let safe = self.block();
                self.branch(is_min, check_b, safe);
                self.current = Some(check_b);
                let neg_one = self.asm.alloc_node(Const::I64(-1));
                let is_neg_one = self
                    .asm
                    .alloc_node(CILNode::BinOp(b.node, neg_one, BinOp::Eq));
                let deopt = self.spec_deopt_target();
                self.branch(is_neg_one, deopt, safe);
                self.current = Some(safe);
                let result = self.raw(
                    "FloorDivSmallUnchecked",
                    &[I64, I64],
                    I64,
                    vec![a.node, b.node],
                );
                return Value::deferred(result, I64);
            }
            let result = self.py_int_call(
                "FloorDivSmallPair",
                &[I64, I64],
                py_int,
                vec![a.node, b.node],
            );
            return Value::deferred(result, py_int);
        }

        if b.ty == I64 {
            if !b_nonzero {
                if a.kind == ValueKind::Deferred {
                    a = self.materialize(a);
                }
                if b.kind == ValueKind::Deferred {
                    b = self.materialize(b);
                }
                let zero = self.asm.alloc_node(Const::I64(0));
                let is_zero = self.asm.alloc_node(CILNode::BinOp(b.node, zero, BinOp::Eq));
                let bad = self.block();
                let ok = self.block();
                self.branch(is_zero, bad, ok);
                self.current = Some(bad);
                let err = self.raw("ZeroDivision", &[], OBJ, vec![]);
                self.fail_with(err, flow);
                self.current = Some(ok);
            }
            let a_py = self.value_as(a, py_int);
            return if is_mod {
                let result = self.py_int_call("ModSmall", &[py_int, I64], I64, vec![a_py, b.node]);
                Value::deferred(result, I64)
            } else {
                let result =
                    self.py_int_call("FloorDivSmall", &[py_int, I64], py_int, vec![a_py, b.node]);
                Value::deferred(result, py_int)
            };
        }

        if !b_nonzero {
            if a.kind == ValueKind::Deferred {
                a = self.materialize(a);
            }
            if b.ty != py_int {
                let b_py = self.value_as(b, py_int);
                let slot = self.save_as(b_py, py_int);
                b = self.temp_value(slot);
            } else if b.kind == ValueKind::Deferred {
                b = self.materialize(b);
            }
            let non_zero = self.py_int_call("ToBool", &[py_int], Type::Bool, vec![b.node]);
            let bad = self.block();
            let ok = self.block();
            self.branch(non_zero, ok, bad);
            self.current = Some(bad);
            let err = self.raw("ZeroDivision", &[], OBJ, vec![]);
            self.fail_with(err, flow);
            self.current = Some(ok);
        }
        let a_py = self.value_as(a, py_int);
        let b_py = self.value_as(b, py_int);
        let name = if is_mod {
            "ModNonZero"
        } else {
            "FloorDivNonZero"
        };
        let result = self.py_int_call(name, &[py_int, py_int], py_int, vec![a_py, b_py]);
        Value::deferred(result, py_int)
    }
    #[allow(clippy::too_many_arguments)]
    pub(super) fn binary_op(
        &mut self,
        op: ir::Binary,
        a_expr: Option<&Expr>,
        a_ty: ir::Type,
        a: Value,
        b_expr: Option<&Expr>,
        b_ty: ir::Type,
        b: Value,
        small: bool,
        flow: Flow,
    ) -> Result<Value> {
        let integers = a_ty == ir::Type::Int && b_ty == ir::Type::Int;
        let args = &[a, b];
        if integers && matches!(op, ir::Binary::FloorDivide | ir::Binary::Modulo) {
            return Ok(self.emit_int_divmod(op, a_expr, a, b_expr, b, small, flow));
        }
        if integers && a.ty == I64 && b.ty == I64 {
            if let Some(binop) = match op {
                ir::Binary::Add if small => Some(BinOp::Add),
                ir::Binary::Subtract if small => Some(BinOp::Sub),
                ir::Binary::Multiply if small => Some(BinOp::Mul),
                ir::Binary::BitAnd => Some(BinOp::And),
                ir::Binary::BitOr => Some(BinOp::Or),
                ir::Binary::BitXor => Some(BinOp::XOr),
                _ => None,
            } {
                let result = self.asm.alloc_node(CILNode::BinOp(a.node, b.node, binop));
                return Ok(Value::deferred(result, I64));
            }
            if matches!(op, ir::Binary::LeftShift | ir::Binary::RightShift)
                && (matches!(op, ir::Binary::RightShift) || small)
                && b_expr.is_some_and(|expr| {
                    self.ranges
                        .integer(expr)
                        .is_some_and(|r| r.min >= 0 && r.max < 64)
                })
            {
                let shift = self
                    .asm
                    .int_cast(b.node, cilly::Int::I32, ExtendKind::SignExtend);
                let binop = if matches!(op, ir::Binary::LeftShift) {
                    BinOp::Shl
                } else {
                    BinOp::Shr
                };
                let result = self.asm.alloc_node(CILNode::BinOp(a.node, shift, binop));
                return Ok(Value::deferred(result, I64));
            }
            if self.spec_mode {
                match op {
                    ir::Binary::Add => {
                        return Ok(self.spec_checked_add(
                            a,
                            const_i64(a_expr),
                            b,
                            const_i64(b_expr),
                        ));
                    }
                    ir::Binary::Subtract => {
                        return Ok(self.spec_checked_sub(a, b, const_i64(b_expr)));
                    }
                    ir::Binary::Multiply => {
                        return Ok(self.spec_checked_mul(
                            a,
                            const_i64(a_expr),
                            b,
                            const_i64(b_expr),
                        ));
                    }
                    ir::Binary::LeftShift => {
                        return Ok(self.spec_checked_shl(a, b, const_i64(b_expr), flow));
                    }
                    ir::Binary::RightShift => {
                        if let Some(c) = const_i64(b_expr)
                            && (0..64).contains(&c)
                        {
                            let shift = self.asm.alloc_node(Const::I32(c as i32));
                            let result =
                                self.asm
                                    .alloc_node(CILNode::BinOp(a.node, shift, BinOp::Shr));
                            return Ok(Value::deferred(result, I64));
                        }
                    }
                    _ => {}
                }
            }
        }
        Ok(match op {
            ir::Binary::Add if integers => self.integer_arithmetic("Add", args),
            ir::Binary::Add => self.value_op("Add", args),
            ir::Binary::Subtract => self.integer_arithmetic("Sub", args),
            ir::Binary::Multiply if integers => self.integer_arithmetic("Mul", args),
            ir::Binary::Multiply => self.op("Mul", args, flow),
            ir::Binary::Modulo if integers => self.integer_checked_op("ModInt", args, flow),
            ir::Binary::Modulo => self.op("Mod", args, flow),
            ir::Binary::FloorDivide if integers => {
                self.integer_checked_op("FloorDivInt", args, flow)
            }
            ir::Binary::FloorDivide => self.op("FloorDiv", args, flow),
            ir::Binary::BitAnd if integers => self.integer_arithmetic("BitAnd", args),
            ir::Binary::BitAnd => self.value_op("BitAnd", args),
            ir::Binary::BitOr if integers => self.integer_arithmetic("BitOr", args),
            ir::Binary::BitOr => self.value_op("BitOr", args),
            ir::Binary::BitXor if integers => self.integer_arithmetic("BitXor", args),
            ir::Binary::BitXor => self.value_op("BitXor", args),
            ir::Binary::LeftShift if integers => {
                self.integer_checked_op("LeftShiftInt", args, flow)
            }
            ir::Binary::LeftShift => self.op("LeftShift", args, flow),
            ir::Binary::RightShift if integers => {
                self.integer_checked_op("RightShiftInt", args, flow)
            }
            ir::Binary::RightShift => self.op("RightShift", args, flow),
            _ => return Err("unsupported binary op".into()),
        })
    }
    pub(super) fn eval_inner(&mut self, v: &Expr, flow: Flow, small: bool) -> Result<Value> {
        Ok(match &v.kind {
            E::Local(i) => self.local_value(*i as u32),
            E::Bind(slot, rhs) => {
                let mut val = self.eval(rhs, flow)?;
                if val.kind == ValueKind::Deferred {
                    val = self.materialize(val);
                }
                self.store_value(*slot as u32, val);
                val
            }
            E::Int(n) => self.integer(n),
            E::Str(t) => self.string_value(t),
            E::Bytes(data) => self.bytes_literal(data),
            E::Bool(b) => {
                let value = self.asm.alloc_node(Const::Bool(*b));
                Value::pure(value, Type::Bool)
            }
            E::None => Value::pure(self.none(), OBJ),
            E::Binary(op, a_expr, b_expr, ..) => {
                let [a, b] = self.eval_pair(a_expr, b_expr, flow)?;
                self.binary_op(
                    *op,
                    Some(a_expr),
                    a_expr.ty,
                    a,
                    Some(b_expr),
                    b_expr.ty,
                    b,
                    small,
                    flow,
                )?
            }
            E::Unary(ast::UnaryOp::USub, x) if x.ty == ir::Type::Int => {
                if let Some(c) = const_i64(Some(v)) {
                    let constant = self.asm.alloc_node(Const::I64(c));
                    return Ok(Value::pure(constant, I64));
                }
                let x = self.eval(x, flow)?;
                if small && x.ty == I64 {
                    let zero = self.asm.alloc_node(Const::I64(0));
                    let result = self
                        .asm
                        .alloc_node(CILNode::BinOp(zero, x.node, BinOp::Sub));
                    return Ok(Value::deferred(result, I64));
                }
                if self.spec_mode && x.ty == I64 {
                    return Ok(self.spec_checked_neg(x));
                }
                self.integer_arithmetic("Neg", &[x])
            }
            E::Unary(ast::UnaryOp::Invert, x) if x.ty == ir::Type::Int => {
                let x = self.eval(x, flow)?;
                if x.ty == I64 {
                    let minus_one = self.asm.alloc_node(Const::I64(-1));
                    let result = self
                        .asm
                        .alloc_node(CILNode::BinOp(x.node, minus_one, BinOp::XOr));
                    return Ok(Value::deferred(result, I64));
                }
                self.integer_arithmetic("Invert", &[x])
            }
            E::Unary(ast::UnaryOp::UAdd, x) if x.ty == ir::Type::Int => self.eval(x, flow)?,
            E::Unary(ast::UnaryOp::Not, x) => {
                let x = self.eval(x, flow)?;
                let truth = self.truth_value(x);
                let negated = self.invert_bool(truth);
                Value::deferred(negated, Type::Bool)
            }
            E::Unary(ast::UnaryOp::USub, x) => {
                let x = self.eval(x, flow)?;
                self.value_op("Neg", &[x])
            }
            E::Unary(ast::UnaryOp::Invert, x) => {
                let x = self.eval(x, flow)?;
                self.value_op("Invert", &[x])
            }
            E::Unary(_, _) => return Err("unsupported unary op".into()),
            E::Compare(arg_exprs, ops) => {
                if let [op] = ops.as_slice() {
                    let args = self.eval_operands(arg_exprs, flow)?;
                    let (condition, invert) = self.compare_condition(*op, arg_exprs, &args)?;
                    let result = if invert {
                        self.invert_bool(condition)
                    } else {
                        condition
                    };
                    Value::deferred(result, Type::Bool)
                } else if arg_exprs.len() == ops.len() + 1 && !ops.is_empty() {
                    let out = self.slot(Type::Bool);
                    let yes = self.block();
                    let no = self.block();
                    let done = self.block();
                    self.branch_compare_chain(arg_exprs, ops, flow, yes, no)?;
                    self.current = Some(yes);
                    let t = self.asm.alloc_node(Const::Bool(true));
                    self.store(out, t);
                    self.jump(done);
                    self.current = Some(no);
                    let f = self.asm.alloc_node(Const::Bool(false));
                    self.store(out, f);
                    self.jump(done);
                    self.current = Some(done);
                    self.temp_value(out)
                } else {
                    return Err("unsupported comparison chain".into());
                }
            }
            E::Boolean(and, values) => {
                let out = self.slot(self.value_type(v.ty));
                let done = self.block();
                for (i, operand) in values.iter().enumerate() {
                    let mut val = self.eval(operand, flow)?;
                    if i + 1 == values.len() {
                        self.store_value(out, val);
                    } else {
                        let next = self.block();
                        if self.local_type(out) == val.ty {
                            self.store_value(out, val);
                            if *and {
                                self.test_slot(out, next, done);
                            } else {
                                self.test_slot(out, done, next);
                            }
                        } else {
                            if val.kind == ValueKind::Deferred {
                                val = self.materialize(val);
                            }
                            self.store_value(out, val);
                            if *and {
                                self.test_value(val, next, done);
                            } else {
                                self.test_value(val, done, next);
                            }
                        }
                        self.current = Some(next);
                    }
                }
                self.jump(done);
                self.current = Some(done);
                self.temp_value(out)
            }
            E::BooleanValue(and, left, right, predicate) => {
                let mut val = self.eval(left, flow)?;
                if val.kind == ValueKind::Deferred
                    || (predicate.is_some() && matches!(val.kind, ValueKind::Local(_)))
                {
                    val = self.materialize(val);
                }
                let out = self.slot(self.value_type(v.ty));
                let take_left = self.block();
                let eval_right = self.block();
                let done = self.block();
                let (yes, no) = if *and {
                    (eval_right, take_left)
                } else {
                    (take_left, eval_right)
                };
                if let Some(pred) = predicate {
                    self.store_value(pred.receiver as u32, val);
                    self.branch_expr(&pred.condition, flow, yes, no)?;
                } else {
                    self.test_value(val, yes, no);
                }
                self.current = Some(take_left);
                self.store_value(out, val);
                self.jump(done);
                self.current = Some(eval_right);
                let rhs = self.eval(right, flow)?;
                self.store_value(out, rhs);
                self.jump(done);
                self.current = Some(done);
                self.temp_value(out)
            }
            E::Conditional(cond, a, b) => {
                let yes = self.block();
                let no = self.block();
                let done = self.block();
                let out = self.slot(self.value_type(v.ty));
                self.branch_expr(cond, flow, yes, no)?;
                for (blk, expr) in [(yes, a), (no, b)] {
                    self.current = Some(blk);
                    let x = self.eval(expr, flow)?;
                    self.store_value(out, x);
                    self.jump(done);
                }
                self.current = Some(done);
                self.temp_value(out)
            }
            E::Scope { body, value, clear } => {
                self.suite(body, flow)?;
                let mut result = self.eval(value, flow)?;
                if !clear.is_empty() && !matches!(result.kind, ValueKind::Pure | ValueKind::Temp(_))
                {
                    result = self.materialize(result);
                }
                self.clear(clear);
                result
            }
            E::Present(x) | E::Unwrap(x) => self.eval(x, flow)?,
            E::Absent(x) => {
                let value = self.eval(x, flow)?;
                self.discard(value);
                Value::pure(self.none(), OBJ)
            }
            E::Call(i, args) => {
                let a = self.arguments(args, flow)?;
                self.call(*i, &a, flow)
            }
            E::Construct { initializer, args } => {
                let mut a = self.arguments(args, flow)?;
                let ir::Type::Class(c) = v.ty else {
                    return Err("constructor without class type".into());
                };
                if let Some(rec) = self.record_classes.get(c).and_then(Option::as_ref)
                    && rec.ctor_ref.is_none()
                {
                    // A value-type record: the checked initializer only stores its
                    // source-ordered arguments into the fields, in order.
                    let rec_ty = Type::ClassRef(rec.class_ref);
                    let fields = rec.fields.clone();
                    let field_types = rec.field_types.clone();
                    let slot = self.slot(rec_ty);
                    let addr = self.asm.alloc_node(CILNode::LdLocA(slot));
                    let tpe = self.asm.alloc_type(rec_ty);
                    let init = self.asm.init_obj(addr, tpe);
                    self.push(init);
                    for (k, value) in a.into_iter().enumerate() {
                        let value = self.value_as(value, field_types[k]);
                        let addr = self.asm.alloc_node(CILNode::LdLocA(slot));
                        let store = self.asm.set_field(fields[k], addr, value);
                        self.push(store);
                    }
                    self.temp_value(slot)
                } else if let Some(rec) = self.record_classes.get(c).and_then(Option::as_ref) {
                    let ctor = rec.ctor_ref.expect("reference record constructor");
                    let rec_ty = Type::ClassRef(rec.class_ref);
                    let record = self.asm.alloc_node(CILNode::call(ctor, []));
                    let record = self.save_as(record, rec_ty);
                    let record_val = self.temp_value(record);
                    a.insert(0, record_val);
                    let init_result = self.call(*initializer, &a, flow);
                    self.discard(init_result);
                    record_val
                } else {
                    let layout = self.record_layout(c);
                    let record = self.raw("RecordWithLayout", &[OBJ], OBJ, vec![layout]);
                    let record = self.save(record);
                    let record_val = self.temp_value(record);
                    a.insert(0, record_val);
                    let init_result = self.call(*initializer, &a, flow);
                    self.discard(init_result);
                    record_val
                }
            }
            E::Field(obj, idx) if matches!(obj.ty, ir::Type::Tuple(_)) => {
                let o = self.eval(obj, flow)?;
                let i = self.integer(&idx.to_string());
                self.get(o, i, flow)
            }
            E::Field(obj, idx) => {
                let ir::Type::Class(class) = obj.ty else {
                    return Err(format!("field on {:?}", obj.ty));
                };
                if let Some(rec) = self.record_classes.get(class).and_then(Option::as_ref) {
                    let field = rec.fields[*idx];
                    let field_ty = rec.field_types[*idx];
                    let rec_ty = Type::ClassRef(rec.class_ref);
                    let o = self.eval(obj, flow)?;
                    let object = match o.ty {
                        // Read the field in place, without copying the record.
                        Type::Ref(inner) if self.asm[inner] == rec_ty => o.node,
                        _ => self.value_as(o, rec_ty),
                    };
                    let loaded = self.asm.ld_field(object, field);
                    if small && field_ty == self.py_int_type() {
                        let unboxed = self.convert(loaded, field_ty, I64);
                        Value::deferred(unboxed, I64)
                    } else {
                        Value::deferred(loaded, field_ty)
                    }
                } else {
                    let (layout, slot) = self.class_field(obj.ty, *idx)?;
                    let o = self.eval(obj, flow)?;
                    let object = self.value_as(o, OBJ);
                    let i32_type = Type::Int(cilly::Int::I32);
                    let value = self.raw(
                        "FieldAt",
                        &[OBJ, OBJ, i32_type],
                        OBJ,
                        vec![object, layout, slot],
                    );
                    Value::deferred(value, OBJ)
                }
            }
            E::List(xs) if v.ty == ir::Type::ListInt => {
                let args = self.eval_operands(xs, flow)?;
                self.int_list(&args)
            }
            E::List(xs) if let Some(list) = self.typed_list(v.ty) => {
                let args = self.eval_operands(xs, flow)?;
                self.typed_list_display(list, &args)
            }
            E::List(xs) | E::Tuple(xs) => {
                let args = self.eval_operands(xs, flow)?;
                self.list(&args)
            }
            E::Dict(entries) => self.dict_literal(entries, v.ty, flow)?,
            E::Set { values, .. } => self.set_literal(values, flow)?,
            E::Exception { kind, message } => {
                let k = self.string_value(exception_name(*kind)?);
                let msg = if let Some(m) = message {
                    self.eval(m, flow)?
                } else {
                    self.string_value("")
                };
                let n = self.primitive_values("Exception", &[k, msg], OBJ);
                Value::deferred(n, OBJ)
            }
            E::Builtin(b, args) => self.builtin(b, args, v.ty, small, flow)?,
            _ => {
                return Err(format!(
                    "unsupported expression {:?} ({:?})",
                    std::mem::discriminant(&v.kind),
                    v.ty
                ));
            }
        })
    }
}
