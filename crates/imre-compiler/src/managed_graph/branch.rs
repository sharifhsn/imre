//! Boolean truthiness, comparison conditions, and structured branching.
use super::*;

impl<'a> Body<'a> {
    pub(super) fn invert_bool(&mut self, value: Node) -> Node {
        let false_const = self.asm.alloc_node(Const::Bool(false));
        self.asm
            .alloc_node(CILNode::BinOp(value, false_const, BinOp::Eq))
    }
    pub(super) fn integer_condition(
        &mut self,
        op: ast::CmpOp,
        name: &str,
        args: &[Value],
    ) -> (Node, bool) {
        if !args.iter().all(|arg| arg.ty == I64) {
            return (self.integer_operator(name, args, Type::Bool), false);
        }
        let (operation, invert) = match op {
            ast::CmpOp::Eq => (BinOp::Eq, false),
            ast::CmpOp::NotEq => (BinOp::Eq, true),
            ast::CmpOp::Lt => (BinOp::Lt, false),
            ast::CmpOp::LtE => (BinOp::Gt, true),
            ast::CmpOp::Gt => (BinOp::Gt, false),
            ast::CmpOp::GtE => (BinOp::Lt, true),
            _ => unreachable!("unsupported integer comparison {op:?}"),
        };
        let value = self
            .asm
            .alloc_node(CILNode::BinOp(args[0].node, args[1].node, operation));
        (value, invert)
    }
    pub(super) fn truth_value(&mut self, value: Value) -> Node {
        match value.ty {
            Type::Bool => value.node,
            I64 => {
                let zero = self.asm.alloc_node(Const::I64(0));
                let is_zero = self
                    .asm
                    .alloc_node(CILNode::BinOp(value.node, zero, BinOp::Eq));
                self.invert_bool(is_zero)
            }
            ty if ty == self.py_int_type() => {
                let sig = self.asm.sig([ty], Type::Bool);
                let method = self.asm.new_methodref(
                    self.types.py_int,
                    "ToBool",
                    sig,
                    MethodKind::Static,
                    [],
                );
                self.asm.alloc_node(CILNode::call(method, [value.node]))
            }
            ty if ty == self.py_int_list_type() => self.inline_int_list_bool_val(value),
            ty if ty == self.obj_list_type() => {
                self.raw("ListToBool", &[ty], Type::Bool, vec![value.node])
            }
            ty if let Some(list) = self.typed_list_of_clr(ty) => {
                let length = self.typed_list_len(list, value);
                let zero = self.asm.alloc_node(Const::I64(0));
                let empty = self.asm.alloc_node(CILNode::BinOp(length, zero, BinOp::Eq));
                self.invert_bool(empty)
            }
            ty if ty == self.str_int_map_type() => {
                self.str_int_map_call("ToBool", &[ty], Type::Bool, vec![value.node])
            }
            ty if ty == self.py_dict_type() => {
                self.py_dict_call("ToBool", &[ty], Type::Bool, vec![value.node])
            }
            ty if ty == self.py_set_type() => {
                self.py_set_call("ToBool", &[ty], Type::Bool, vec![value.node])
            }
            ty if ty == self.py_byte_array_type() => {
                self.py_byte_array_call("ToBool", &[ty], Type::Bool, vec![value.node])
            }
            Type::PlatformString => self.raw(
                "StrToBool",
                &[Type::PlatformString],
                Type::Bool,
                vec![value.node],
            ),
            _ => self.primitive_values("Truth", &[value], Type::Bool),
        }
    }
    pub(super) fn is_none_value(&mut self, value: Value) -> Node {
        if value.ty == OBJ {
            let null = self.none();
            self.asm
                .alloc_node(CILNode::BinOp(value.node, null, BinOp::Eq))
        } else {
            self.discard(value);
            self.asm.alloc_node(Const::Bool(false))
        }
    }
    pub(super) fn compare_condition(
        &mut self,
        op: ast::CmpOp,
        arg_exprs: &[Expr],
        args: &[Value],
    ) -> Result<(Node, bool)> {
        if arg_exprs.iter().all(|arg| arg.ty == ir::Type::Int) {
            let integer_op = integer_comparison_method(op)
                .ok_or_else(|| format!("unsupported comparison {op:?}"))?;
            return Ok(self.integer_condition(op, integer_op, args));
        }
        if matches!(op, ast::CmpOp::Eq | ast::CmpOp::NotEq) {
            let eq = if arg_exprs.iter().all(|arg| arg.ty == ir::Type::Bool) {
                let a = self.value_as(args[0], Type::Bool);
                let b = self.value_as(args[1], Type::Bool);
                self.asm.alloc_node(CILNode::BinOp(a, b, BinOp::Eq))
            } else if arg_exprs.iter().all(|arg| arg.ty == ir::Type::Str) {
                let a = self.value_as(args[0], Type::PlatformString);
                let b = self.value_as(args[1], Type::PlatformString);
                self.raw(
                    "StrEq",
                    &[Type::PlatformString, Type::PlatformString],
                    Type::Bool,
                    vec![a, b],
                )
            } else {
                self.primitive_values("EqValue", args, Type::Bool)
            };
            return Ok((eq, matches!(op, ast::CmpOp::NotEq)));
        }
        let boxed_op = ordered_comparison_method(op)
            .ok_or_else(|| format!("unsupported comparison {op:?}"))?;
        let result = self.primitive_values(boxed_op, args, OBJ);
        Ok((self.asm.unbox_any(result, Type::Bool), false))
    }
    pub(super) fn test_value(&mut self, value: Value, yes: u32, no: u32) {
        if value.ty == I64 {
            let zero = self.asm.alloc_node(Const::I64(0));
            let is_zero = self
                .asm
                .alloc_node(CILNode::BinOp(value.node, zero, BinOp::Eq));
            self.branch(is_zero, no, yes);
        } else {
            let t = self.truth_value(value);
            self.branch(t, yes, no);
        }
    }
    pub(super) fn test_slot(&mut self, s: Slot, yes: u32, no: u32) {
        let value = self.local_value(s);
        self.test_value(value, yes, no);
    }
    pub(super) fn branch_expr(
        &mut self,
        value: &Expr,
        flow: Flow,
        yes: u32,
        no: u32,
    ) -> Result<()> {
        match &value.kind {
            E::Bool(b) => self.jump(if *b { yes } else { no }),
            E::Local(i) => self.test_slot(*i as u32, yes, no),
            E::Unary(ast::UnaryOp::Not, operand) => self.branch_expr(operand, flow, no, yes)?,
            E::Boolean(and, values) if let Some((last, leading)) = values.split_last() => {
                for operand in leading {
                    let next = self.block();
                    let (yes, no) = if *and { (next, no) } else { (yes, next) };
                    self.branch_expr(operand, flow, yes, no)?;
                    self.current = Some(next);
                }
                self.branch_expr(last, flow, yes, no)?;
            }
            E::BooleanValue(and, left, right, None) => {
                let next = self.block();
                let (l_yes, l_no) = if *and { (next, no) } else { (yes, next) };
                self.branch_expr(left, flow, l_yes, l_no)?;
                self.current = Some(next);
                self.branch_expr(right, flow, yes, no)?;
            }
            E::Compare(arg_exprs, ops) if let [op] = ops.as_slice() => {
                let args = self.eval_operands(arg_exprs, flow)?;
                let (condition, invert) = self.compare_condition(*op, arg_exprs, &args)?;
                if invert {
                    self.branch(condition, no, yes);
                } else {
                    self.branch(condition, yes, no);
                }
            }
            E::Compare(arg_exprs, ops) if arg_exprs.len() == ops.len() + 1 && !ops.is_empty() => {
                self.branch_compare_chain(arg_exprs, ops, flow, yes, no)?;
            }
            E::Builtin(Builtin::Bool, args) if let [arg] = args.as_slice() => {
                self.branch_expr(arg, flow, yes, no)?;
            }
            E::Builtin(Builtin::IsNone, args) if let [arg] = args.as_slice() => {
                let arg = self.eval(arg, flow)?;
                let is_none = self.is_none_value(arg);
                self.branch(is_none, yes, no);
            }
            E::Builtin(Builtin::Text(ir::TextOperation::StartsWith), arg_exprs)
                if arg_exprs.len() == 2 =>
            {
                let args = self.eval_operands(arg_exprs, flow)?;
                let matched = self.primitive_values("StartsWithValue", &args, Type::Bool);
                self.branch(matched, yes, no);
            }
            E::Builtin(Builtin::SetContains, arg_exprs) if arg_exprs.len() == 2 => {
                let args = self.eval_operands(arg_exprs, flow)?;
                let matched = self.emit_set_contains(arg_exprs[1].ty, args[0], args[1]);
                self.branch(matched, yes, no);
            }
            E::Builtin(Builtin::DictContains, arg_exprs) if arg_exprs.len() == 2 => {
                let args = self.eval_operands(arg_exprs, flow)?;
                let matched = self.emit_dict_contains(arg_exprs[1].ty, args[0], args[1]);
                self.branch(matched, yes, no);
            }
            _ => {
                let condition = self.eval(value, flow)?;
                self.test_value(condition, yes, no);
            }
        }
        Ok(())
    }
    pub(super) fn branch_compare_chain(
        &mut self,
        arg_exprs: &[Expr],
        ops: &[ast::CmpOp],
        flow: Flow,
        yes: u32,
        no: u32,
    ) -> Result<()> {
        let mut prev = self.eval(&arg_exprs[0], flow)?;
        for (i, &op) in ops.iter().enumerate() {
            let rhs_expr = &arg_exprs[i + 1];
            let last = i + 1 == ops.len();
            let spill_prev = match prev.kind {
                ValueKind::Pure | ValueKind::Temp(_) => false,
                ValueKind::Local(_) => expr_mutates_local(rhs_expr),
                ValueKind::Deferred => !last || !self.is_inline_expr_in_mode(rhs_expr),
            };
            if spill_prev {
                prev = self.materialize(prev);
            }
            let mut curr = self.eval(rhs_expr, flow)?;
            if !last && curr.kind == ValueKind::Deferred {
                curr = self.materialize(curr);
            }
            let (condition, invert) =
                self.compare_condition(op, &arg_exprs[i..=i + 1], &[prev, curr])?;
            if last {
                if invert {
                    self.branch(condition, no, yes);
                } else {
                    self.branch(condition, yes, no);
                }
            } else {
                let next = self.block();
                if invert {
                    self.branch(condition, no, next);
                } else {
                    self.branch(condition, next, no);
                }
                self.current = Some(next);
                prev = curr;
            }
        }
        Ok(())
    }
}
