//! Managed lowering for Imre IR Builtin operations.
use super::*;

impl<'a> Body<'a> {
    pub(super) fn builtin(
        &mut self,
        b: &Builtin,
        args: &[Expr],
        ty: ir::Type,
        small: bool,
        flow: Flow,
    ) -> Result<Value> {
        let a = self.eval_operands(args, flow)?;
        if matches!(
            b,
            Builtin::Len
                | Builtin::Bool
                | Builtin::Append
                | Builtin::SequenceGetInBounds
                | Builtin::ListGetBoundedInBounds { .. }
                | Builtin::ListGet(_)
                | Builtin::ListGetBounded { .. }
        ) && let Some(list) = args.first().and_then(|first| self.typed_list(first.ty))
        {
            return self.typed_list_builtin(list, b, &a, flow);
        }
        let py_int = self.py_int_type();
        let py_int_list = self.py_int_list_type();
        Ok(match b {
            Builtin::ActiveException if a.len() == 0 => {
                let caught = flow.caught.ok_or("active exception outside handler")?;
                self.temp_value(caught)
            }
            Builtin::GlobalSet(i) if a.len() == 1 => {
                let field_ty = self.asm[self.globals[*i]].tpe();
                let n = self.value_as(a[0], field_ty);
                let r = self.asm.set_static_field(self.globals[*i], n);
                self.push(r);
                Value::pure(self.none(), OBJ)
            }
            Builtin::GlobalGet(i) if a.len() == 0 => {
                let field_ty = self.asm[self.globals[*i]].tpe();
                let n = self
                    .asm
                    .alloc_node(CILNode::LdStaticField(self.globals[*i]));
                Value::deferred(n, field_ty)
            }
            Builtin::IsInstance(kinds) if a.len() == 1 => match kinds.as_slice() {
                [] => Value::pure(self.asm.alloc_node(Const::Bool(false)), Type::Bool),
                [single] => {
                    let matched = self.instance_check(a[0], *single)?;
                    Value::deferred(matched, Type::Bool)
                }
                many => {
                    let value = self.materialize(a[0]);
                    let mut combined = self.instance_check(value, many[0])?;
                    for &kind in &many[1..] {
                        let next = self.instance_check(value, kind)?;
                        combined = self
                            .asm
                            .alloc_node(CILNode::BinOp(combined, next, BinOp::Or));
                    }
                    Value::deferred(combined, Type::Bool)
                }
            },
            Builtin::UnionInject if a.len() == 1 => a[0],
            Builtin::UnionProject if a.len() == 1 => {
                let target = self.value_type(ty);
                if a[0].ty == target {
                    a[0]
                } else {
                    let node = self.value_as(a[0], target);
                    Value::deferred(node, target)
                }
            }
            Builtin::Bytes if a.len() == 1 => self.op("Bytes", &a, flow),
            Builtin::BytesGet if a.len() == 2 => {
                if a[1].ty == I64 {
                    let i32_type = Type::Int(cilly::Int::I32);
                    let bytes = self.value_as(a[0], OBJ);
                    let res = self.raw(
                        "BytesGetSmallAt",
                        &[OBJ, I64],
                        i32_type,
                        vec![bytes, a[1].node],
                    );
                    let slot = self.save_as(res, i32_type);
                    let val = self.asm.ld_loc(slot);
                    let zero = self.asm.alloc_node(Const::I32(0));
                    let invalid = self.asm.alloc_node(CILNode::BinOp(val, zero, BinOp::Lt));
                    let bad = self.block();
                    let ok = self.block();
                    self.branch(invalid, bad, ok);
                    self.current = Some(bad);
                    let err = self.raw("BytesIndexOutOfRange", &[], OBJ, vec![]);
                    self.fail_with(err, flow);
                    self.current = Some(ok);
                    let ok_val = self.asm.ld_loc(slot);
                    let wide = self
                        .asm
                        .int_cast(ok_val, cilly::Int::I64, ExtendKind::ZeroExtend);
                    Value::deferred(wide, I64)
                } else {
                    self.get(a[0], a[1], flow)
                }
            }
            Builtin::StringGet if a.len() == 2 => self.get(a[0], a[1], flow),
            Builtin::TupleGet if a.len() == 2 => self.get(a[0], a[1], flow),
            Builtin::BytesValidateUtf8 if a.len() == 1 => self.op("BytesValidateUtf8", &a, flow),
            Builtin::DictGet if a.len() == 2 => {
                if a[0].ty == self.str_int_map_type() || self.is_str_int_dict(args[0].ty) {
                    self.get_str_int_map(a[0], a[1], small, flow)
                } else {
                    self.op("DictGet", &a, flow)
                }
            }
            Builtin::DictTryGet(_) if a.len() == 2 => {
                if a[0].ty == self.str_int_map_type() || self.is_str_int_dict(args[0].ty) {
                    let sim_ty = self.str_int_map_type();
                    let map = self.value_as(a[0], sim_ty);
                    let key = self.value_as(a[1], Type::PlatformString);
                    let node = self.str_int_map_call(
                        "TryGetOrNull",
                        &[sim_ty, Type::PlatformString],
                        OBJ,
                        vec![map, key],
                    );
                    Value::deferred(node, OBJ)
                } else {
                    self.value_op("DictTryGet", &a)
                }
            }
            Builtin::DictTryGet(_) | Builtin::DictGetDefault if a.len() == 3 => {
                if a[0].ty == self.str_int_map_type() || self.is_str_int_dict(args[0].ty) {
                    let sim_ty = self.str_int_map_type();
                    let map = self.value_as(a[0], sim_ty);
                    let key = self.value_as(a[1], Type::PlatformString);
                    if ty == ir::Type::Int {
                        if small && a[2].ty == I64 {
                            let node = self.str_int_map_call(
                                "GetOrDefaultInt64",
                                &[sim_ty, Type::PlatformString, I64],
                                I64,
                                vec![map, key, a[2].node],
                            );
                            Value::deferred(node, I64)
                        } else {
                            let def = self.value_as(a[2], py_int);
                            let node = self.str_int_map_call(
                                "GetOrDefaultPyInt",
                                &[sim_ty, Type::PlatformString, py_int],
                                py_int,
                                vec![map, key, def],
                            );
                            Value::deferred(node, py_int)
                        }
                    } else {
                        let def = self.value_as(a[2], OBJ);
                        let node = self.str_int_map_call(
                            "GetOrDefaultObj",
                            &[sim_ty, Type::PlatformString, OBJ],
                            OBJ,
                            vec![map, key, def],
                        );
                        Value::deferred(node, OBJ)
                    }
                } else {
                    self.value_op("DictGetDefault", &a)
                }
            }
            Builtin::DictSetDefault if a.len() == 3 => {
                if a[0].ty == self.str_int_map_type() || self.is_str_int_dict(args[0].ty) {
                    let sim_ty = self.str_int_map_type();
                    let map = self.value_as(a[0], sim_ty);
                    let key = self.value_as(a[1], Type::PlatformString);
                    if small && a[2].ty == I64 {
                        let node = self.str_int_map_call(
                            "SetDefaultInt64",
                            &[sim_ty, Type::PlatformString, I64],
                            I64,
                            vec![map, key, a[2].node],
                        );
                        Value::deferred(node, I64)
                    } else {
                        let def = self.value_as(a[2], py_int);
                        let node = self.str_int_map_call(
                            "SetDefaultPyInt",
                            &[sim_ty, Type::PlatformString, py_int],
                            py_int,
                            vec![map, key, def],
                        );
                        Value::deferred(node, py_int)
                    }
                } else {
                    self.value_op("DictSetDefault", &a)
                }
            }
            Builtin::DictPop if a.len() == 2 => {
                if a[0].ty == self.str_int_map_type() || self.is_str_int_dict(args[0].ty) {
                    let sim_ty = self.str_int_map_type();
                    let map = self.value_as(a[0], sim_ty);
                    let key = self.value_as(a[1], Type::PlatformString);
                    let node = self.str_int_map_call(
                        "PopObj",
                        &[sim_ty, Type::PlatformString],
                        OBJ,
                        vec![map, key],
                    );
                    self.checked(node, flow)
                } else {
                    self.op("DictPop", &a, flow)
                }
            }
            Builtin::DictPop if a.len() == 3 => {
                if a[0].ty == self.str_int_map_type() || self.is_str_int_dict(args[0].ty) {
                    let sim_ty = self.str_int_map_type();
                    let map = self.value_as(a[0], sim_ty);
                    let key = self.value_as(a[1], Type::PlatformString);
                    let def = self.value_as(a[2], OBJ);
                    let node = self.str_int_map_call(
                        "PopDefaultObj",
                        &[sim_ty, Type::PlatformString, OBJ],
                        OBJ,
                        vec![map, key, def],
                    );
                    Value::deferred(node, OBJ)
                } else {
                    self.value_op("DictPopDefault", &a)
                }
            }
            Builtin::DictCopy if a.len() == 1 => {
                if a[0].ty == self.str_int_map_type() || self.is_str_int_dict(args[0].ty) {
                    let sim_ty = self.str_int_map_type();
                    let map = self.value_as(a[0], sim_ty);
                    let node = self.str_int_map_call("CopyMap", &[sim_ty], sim_ty, vec![map]);
                    Value::deferred(node, sim_ty)
                } else if a[0].ty == self.py_dict_type() {
                    let py_dict = self.py_dict_type();
                    let node = self.py_dict_call("CopyDict", &[py_dict], py_dict, vec![a[0].node]);
                    Value::deferred(node, py_dict)
                } else {
                    self.value_op("DictCopy", &a)
                }
            }
            Builtin::DictContains if a.len() == 2 => {
                let matched = self.emit_dict_contains(args[1].ty, a[0], a[1]);
                Value::deferred(matched, Type::Bool)
            }
            Builtin::DictClear if a.len() == 1 => {
                if a[0].ty == self.str_int_map_type() || self.is_str_int_dict(args[0].ty) {
                    let sim_ty = self.str_int_map_type();
                    let map = self.value_as(a[0], sim_ty);
                    self.str_int_map_call_void("ClearMap", &[sim_ty], vec![map]);
                    Value::pure(self.none(), OBJ)
                } else {
                    self.value_op("DictClear", &a)
                }
            }
            Builtin::DictUpdate if !a.is_empty() => {
                if a[0].ty == self.str_int_map_type() || self.is_str_int_dict(args[0].ty) {
                    let sim_ty = self.str_int_map_type();
                    let map = self.ensure_reusable_str_int_map(a[0]);
                    for &source in &a[1..] {
                        let src = self.value_as(source, OBJ);
                        self.str_int_map_call_void(
                            "UpdateObj",
                            &[sim_ty, OBJ],
                            vec![map.node, src],
                        );
                    }
                } else {
                    for &source in &a[1..] {
                        let update = self.primitive_values("DictUpdate", &[a[0], source], OBJ);
                        let pop = self.asm.alloc_root(CILRoot::Pop(update));
                        self.push(pop);
                    }
                }
                Value::pure(self.none(), OBJ)
            }
            Builtin::DictIter(items) if a.len() == 1 => {
                if a[0].ty == self.str_int_map_type() || self.is_str_int_dict(args[0].ty) {
                    let sim_ty = self.str_int_map_type();
                    let map = self.value_as(a[0], sim_ty);
                    let node = self.str_int_map_call("Iter", &[sim_ty], OBJ, vec![map]);
                    Value::deferred(node, OBJ)
                } else {
                    self.value_op(
                        if *items {
                            "DictItemsIter"
                        } else {
                            "DictKeysIter"
                        },
                        &a,
                    )
                }
            }
            Builtin::SetAdd if a.len() == 2 => {
                let py_set = self.py_set_type();
                if a[0].ty == py_set || matches!(args[0].ty, ir::Type::Set(_)) {
                    let s = self.value_as(a[0], py_set);
                    let item = self.value_as(a[1], OBJ);
                    self.py_set_call_void("AddItem", &[py_set, OBJ], vec![s, item]);
                    Value::pure(self.none(), OBJ)
                } else {
                    self.value_op("SetAdd", &a)
                }
            }
            Builtin::SetClear if a.len() == 1 => {
                let ty = self.py_set_type();
                let set = self.value_as(a[0], ty);
                self.py_set_call_void("ClearItems", &[ty], vec![set]);
                Value::pure(self.none(), OBJ)
            }
            Builtin::SetDiscard if a.len() == 2 => {
                let py_set = self.py_set_type();
                if a[0].ty == py_set || matches!(args[0].ty, ir::Type::Set(_)) {
                    let s = self.value_as(a[0], py_set);
                    let item = self.value_as(a[1], OBJ);
                    self.py_set_call_void("DiscardItem", &[py_set, OBJ], vec![s, item]);
                    Value::pure(self.none(), OBJ)
                } else {
                    self.value_op("SetDiscard", &a)
                }
            }
            Builtin::SetContains if a.len() == 2 => {
                let matched = self.emit_set_contains(args[1].ty, a[0], a[1]);
                Value::deferred(matched, Type::Bool)
            }
            Builtin::SetIter if a.len() == 1 => {
                let py_set = self.py_set_type();
                if a[0].ty == py_set || matches!(args[0].ty, ir::Type::Set(_)) {
                    let s = self.value_as(a[0], py_set);
                    let node = self.py_set_call("Iter", &[py_set], OBJ, vec![s]);
                    Value::deferred(node, OBJ)
                } else {
                    self.value_op("SetIter", &a)
                }
            }
            Builtin::KeySet if a.len() == 1 => self.value_op("KeySet", &a),
            Builtin::KeyUnion if a.len() == 2 => self.value_op("KeyUnion", &a),
            Builtin::KeyIntersection if a.len() == 2 => self.value_op("KeyIntersection", &a),
            Builtin::KeyDifference if a.len() == 2 => self.value_op("KeyDifference", &a),
            Builtin::BeginListAppends(_) | Builtin::FinishListAppends(_) if a.is_empty() => {
                Value::pure(self.none(), OBJ)
            }
            Builtin::DictGatherStrInt if a.len() == 2 => {
                let res = self.op("DictGatherStrInt", &a, flow);
                let list = self.value_as(res, py_int_list);
                Value::deferred(list, py_int_list)
            }
            Builtin::DictGatherBytesInt if a.len() == 2 => {
                let res = self.op("DictGatherBytesInt", &a, flow);
                let list = self.value_as(res, py_int_list);
                Value::deferred(list, py_int_list)
            }
            Builtin::RStrip if a.len() == 1 => self.value_op("RStripDefault", &a),
            Builtin::RStrip if a.len() == 2 => self.value_op("RStrip", &a),
            Builtin::ByteArrayNew if a.is_empty() => {
                let ba_ty = self.py_byte_array_type();
                let node = self.py_byte_array_call("New", &[], ba_ty, vec![]);
                Value::deferred(node, ba_ty)
            }
            Builtin::ByteArrayAppend if a.len() == 2 => {
                let ba_ty = self.py_byte_array_type();
                if a[1].ty == I64 && (a[0].ty == ba_ty || args[0].ty == ir::Type::ByteArray) {
                    let ba = self.value_as(a[0], ba_ty);
                    let status = self.py_byte_array_call(
                        "AppendInt64",
                        &[ba_ty, I64],
                        OBJ,
                        vec![ba, a[1].node],
                    );
                    self.checked_null_ok(status, flow);
                    Value::pure(self.none(), OBJ)
                } else {
                    self.op("ByteArrayAppend", &a, flow)
                }
            }
            // The managed extend helper copies a self-source. In-place
            // concatenation of a potentially aliased mutable buffer must
            // instead observe the live export and may raise BufferError.
            Builtin::ByteArrayExtend { augmented }
                if a.len() == 2 && (!*augmented || args[1].ty == ir::Type::Bytes) =>
            {
                self.op("ByteArrayExtend", &a, flow)
            }
            Builtin::ByteArrayReverse if a.len() == 1 => {
                let ba_ty = self.py_byte_array_type();
                if a[0].ty == ba_ty || args[0].ty == ir::Type::ByteArray {
                    let ba = self.value_as(a[0], ba_ty);
                    self.py_byte_array_call_void("ReverseInPlace", &[ba_ty], vec![ba]);
                    Value::pure(self.none(), OBJ)
                } else {
                    self.value_op("ByteArrayReverse", &a)
                }
            }
            Builtin::ListExtendBuffer if a.len() == 1 => {
                let obj_list = self.obj_list_type();
                if ty == ir::Type::ListInt || a[0].ty == py_int_list {
                    self.discard(a[0]);
                    let node = self.py_int_list_call("New", &[], py_int_list, vec![]);
                    Value::deferred(node, py_int_list)
                } else if matches!(ty, ir::Type::List(_)) || a[0].ty == obj_list {
                    self.discard(a[0]);
                    let node = self.raw("ListNew", &[], obj_list, vec![]);
                    Value::deferred(node, obj_list)
                } else {
                    self.value_op("ListExtendBuffer", &a)
                }
            }
            Builtin::ListExtendSnapshot if a.len() == 2 => {
                let obj_list = self.obj_list_type();
                if a[0].ty == py_int_list && a[1].ty == py_int_list {
                    self.py_int_list_call_void(
                        "Extend",
                        &[py_int_list, py_int_list],
                        vec![a[0].node, a[1].node],
                    );
                    Value::pure(self.none(), OBJ)
                } else if self.spec_mode && args[0].ty == ir::Type::ListInt {
                    let dst = self.ensure_reusable_int_list(a[0]);
                    let res = self.primitive_values("ListExtendSnapshot", &[dst, a[1]], OBJ);
                    let pop = self.asm.alloc_root(CILRoot::Pop(res));
                    self.push(pop);
                    let _ = self.spec_check_int_list(dst);
                    Value::pure(self.none(), OBJ)
                } else if a[0].ty == obj_list && a[1].ty == obj_list {
                    self.call_void(
                        "ListExtend",
                        &[obj_list, obj_list],
                        vec![a[0].node, a[1].node],
                    );
                    Value::pure(self.none(), OBJ)
                } else {
                    self.value_op("ListExtendSnapshot", &a)
                }
            }
            Builtin::ListExtendUnhinted if a.len() == 1 => self.value_op("ListExtendUnhinted", &a),
            Builtin::ExceptionCause if a.len() == 1 => self.value_op("Cause", &a),
            Builtin::ExceptionSuppressContext if a.len() == 1 => {
                let suppressed = self.primitive_values("SuppressedValue", &a, Type::Bool);
                Value::deferred(suppressed, Type::Bool)
            }
            Builtin::BinaryOpen(mode @ (0 | 1)) if a.len() == 1 => self.op(
                if *mode == 0 {
                    "OpenBytesRead"
                } else {
                    "OpenBytesWrite"
                },
                &a,
                flow,
            ),
            Builtin::BinaryRead if a.len() == 1 => self.op("ReadBytes", &a, flow),
            Builtin::BinaryWrite if a.len() == 2 => self.op("WriteBytes", &a, flow),
            Builtin::Encode if a.len() == 1 => self.value_op("Encode", &a),
            Builtin::Decode if a.len() == 1 => self.op("Decode", &a, flow),
            Builtin::Append if a.len() == 2 => {
                let obj_list = self.obj_list_type();
                if a[0].ty == py_int_list || args[0].ty == ir::Type::ListInt {
                    if self.spec_mode && a[1].ty == I64 {
                        self.spec_append_int_list(a[0], a[1]);
                        return Ok(Value::pure(self.none(), OBJ));
                    }
                    let list = self.value_as(a[0], py_int_list);
                    if a[1].ty == I64 {
                        self.py_int_list_call_void(
                            "AppendInt64",
                            &[py_int_list, I64],
                            vec![list, a[1].node],
                        );
                    } else {
                        let elem = self.value_as(a[1], py_int);
                        self.py_int_list_call_void(
                            "AppendPyInt",
                            &[py_int_list, py_int],
                            vec![list, elem],
                        );
                    }
                    Value::pure(self.none(), OBJ)
                } else if a[0].ty == obj_list || matches!(args[0].ty, ir::Type::List(_)) {
                    let list = self.value_as(a[0], obj_list);
                    let elem = self.value_as(a[1], OBJ);
                    self.call_void("ListAppend", &[obj_list, OBJ], vec![list, elem]);
                    Value::pure(self.none(), OBJ)
                } else {
                    self.value_op("Append", &a)
                }
            }
            Builtin::Pop if a.len() == 1 => {
                let obj_list = self.obj_list_type();
                if a[0].ty == py_int_list || args[0].ty == ir::Type::ListInt {
                    if self.spec_mode {
                        return Ok(self.spec_pop_int_list(a[0], flow));
                    }
                    let list = self.ensure_reusable_int_list(a[0]);
                    let has_items = self.py_int_list_call(
                        "HasItems",
                        &[py_int_list],
                        Type::Bool,
                        vec![list.node],
                    );
                    let bad = self.block();
                    let ok = self.block();
                    self.branch(has_items, ok, bad);
                    self.current = Some(bad);
                    let err = self.py_int_list_call("PopEmpty", &[], OBJ, vec![]);
                    self.fail_with(err, flow);
                    self.current = Some(ok);
                    if small {
                        let node = self.py_int_list_call(
                            "PopUnsafeInt64",
                            &[py_int_list],
                            I64,
                            vec![list.node],
                        );
                        Value::deferred(node, I64)
                    } else {
                        let node = self.py_int_list_call(
                            "PopUnsafe",
                            &[py_int_list],
                            py_int,
                            vec![list.node],
                        );
                        Value::deferred(node, py_int)
                    }
                } else if a[0].ty == obj_list || matches!(args[0].ty, ir::Type::List(_)) {
                    let list = self.value_as(a[0], obj_list);
                    let node = self.raw("ListPop", &[obj_list], OBJ, vec![list]);
                    self.checked(node, flow)
                } else {
                    self.op("Pop", &a, flow)
                }
            }
            Builtin::Pop if a.len() == 2 => {
                if a[0].ty == py_int_list || args[0].ty == ir::Type::ListInt {
                    let i32_type = Type::Int(cilly::Int::I32);
                    let list = self.ensure_reusable_int_list(a[0]);
                    let resolved = if a[1].ty == I64 {
                        self.py_int_list_call(
                            "ResolveIndex",
                            &[py_int_list, I64],
                            i32_type,
                            vec![list.node, a[1].node],
                        )
                    } else {
                        let idx = self.value_as(a[1], py_int);
                        self.py_int_list_call(
                            "ResolveIndexPyInt",
                            &[py_int_list, py_int],
                            i32_type,
                            vec![list.node, idx],
                        )
                    };
                    let idx_slot = self.save_as(resolved, i32_type);
                    let idx_node = self.asm.ld_loc(idx_slot);
                    let zero = self.asm.alloc_node(Const::I32(0));
                    let invalid = self
                        .asm
                        .alloc_node(CILNode::BinOp(idx_node, zero, BinOp::Lt));
                    let bad = self.block();
                    let ok = self.block();
                    self.branch(invalid, bad, ok);
                    self.current = Some(bad);
                    let err = self.py_int_list_call("PopIndexOutOfRange", &[], OBJ, vec![]);
                    self.fail_with(err, flow);
                    self.current = Some(ok);
                    let idx_ok = self.asm.ld_loc(idx_slot);
                    if small || self.spec_mode {
                        let node = self.py_int_list_call(
                            "PopAtUnsafeInt64",
                            &[py_int_list, i32_type],
                            I64,
                            vec![list.node, idx_ok],
                        );
                        Value::deferred(node, I64)
                    } else {
                        let node = self.py_int_list_call(
                            "PopAtUnsafe",
                            &[py_int_list, i32_type],
                            py_int,
                            vec![list.node, idx_ok],
                        );
                        Value::deferred(node, py_int)
                    }
                } else {
                    self.op("PopAt", &a, flow)
                }
            }
            Builtin::Input if a.is_empty() => self.op("Input", &[], flow),
            Builtin::Input if a.len() == 1 => self.op("InputPrompt", &a, flow),
            Builtin::Repeat if a.len() == 2 => {
                if ty == ir::Type::ListInt {
                    let n = if a[0].ty == I64 && a[1].ty == I64 {
                        self.py_int_list_call(
                            "RepeatInt64",
                            &[I64, I64],
                            OBJ,
                            vec![a[0].node, a[1].node],
                        )
                    } else {
                        let item = self.value_as(a[0], py_int);
                        let times = self.value_as(a[1], py_int);
                        self.py_int_list_call(
                            "RepeatPyInt",
                            &[py_int, py_int],
                            OBJ,
                            vec![item, times],
                        )
                    };
                    let checked = self.checked(n, flow);
                    let list = self.value_as(checked, py_int_list);
                    Value::deferred(list, py_int_list)
                } else {
                    self.op("Repeat", &a, flow)
                }
            }
            Builtin::Str(_) | Builtin::FormatField(_) if a.len() == 1 => {
                if a[0].ty == self.py_int_type() {
                    let sig = self.asm.sig([self.py_int_type()], Type::PlatformString);
                    let method = self.asm.new_methodref(
                        self.types.py_int,
                        "Format",
                        sig,
                        MethodKind::Static,
                        [],
                    );
                    let node = self.asm.alloc_node(CILNode::call(method, [a[0].node]));
                    Value::deferred(node, Type::PlatformString)
                } else if a[0].ty == I64 {
                    let node = self.raw(
                        "StringifyInt64",
                        &[I64],
                        Type::PlatformString,
                        vec![a[0].node],
                    );
                    Value::deferred(node, Type::PlatformString)
                } else {
                    self.value_op("Stringify", &a)
                }
            }
            Builtin::Bool if a.len() == 1 => {
                let truth = self.truth_value(a[0]);
                Value::deferred(truth, Type::Bool)
            }
            Builtin::Int(_) if a.len() == 1 => self.op("ToInt", &a, flow),
            Builtin::IsNone if a.len() == 1 => {
                let is_none = self.is_none_value(a[0]);
                Value::deferred(is_none, Type::Bool)
            }
            Builtin::FormatJoin => match a.as_slice() {
                [] => self.string_value(""),
                [single] => *single,
                [_, _] => {
                    let node = self.primitive_values("Concat2", &a, Type::PlatformString);
                    Value::deferred(node, Type::PlatformString)
                }
                [_, _, _] => {
                    let node = self.primitive_values("Concat3", &a, Type::PlatformString);
                    Value::deferred(node, Type::PlatformString)
                }
                [_, _, _, _] => {
                    let node = self.primitive_values("Concat4", &a, Type::PlatformString);
                    Value::deferred(node, Type::PlatformString)
                }
                parts => {
                    let i32_type = Type::Int(cilly::Int::I32);
                    let len =
                        i32::try_from(parts.len()).map_err(|_| "format join has too many parts")?;
                    let len_node = self.asm.alloc_node(Const::I32(len));
                    let arr = self.raw("NewTextArray", &[i32_type], OBJ, vec![len_node]);
                    let arr_slot = self.save(arr);
                    let arr_val = self.temp_value(arr_slot);
                    for (i, &part) in parts.iter().enumerate() {
                        let arr_node = self.value_as(arr_val, OBJ);
                        let idx_node = self.asm.alloc_node(Const::I32(i as i32));
                        let part_node = self.value_as(part, OBJ);
                        self.call_void(
                            "SetTextItem",
                            &[OBJ, i32_type, OBJ],
                            vec![arr_node, idx_node, part_node],
                        );
                    }
                    let node =
                        self.primitive_values("ConcatArray", &[arr_val], Type::PlatformString);
                    Value::deferred(node, Type::PlatformString)
                }
            },
            Builtin::Slice if a.len() == 4 => {
                let step_const = slice_step_const(&args[3]).filter(|&s| s != 0);
                if a[0].ty == py_int_list || args[0].ty == ir::Type::ListInt {
                    if let Some(step) = step_const {
                        let list = self.value_as(a[0], py_int_list);
                        self.discard(a[3]);
                        let start_none = matches!(args[1].kind, E::None);
                        let stop_none = matches!(args[2].kind, E::None);
                        let node =
                            if (start_none || a[1].ty == I64) && (stop_none || a[2].ty == I64) {
                                let has_start = self.asm.alloc_node(Const::Bool(!start_none));
                                let start_val = if start_none {
                                    self.asm.alloc_node(Const::I64(0))
                                } else {
                                    a[1].node
                                };
                                let has_stop = self.asm.alloc_node(Const::Bool(!stop_none));
                                let stop_val = if stop_none {
                                    self.asm.alloc_node(Const::I64(0))
                                } else {
                                    a[2].node
                                };
                                let step_val = self.asm.alloc_node(Const::I64(step));
                                self.py_int_list_call(
                                    "SliceSmall",
                                    &[py_int_list, Type::Bool, I64, Type::Bool, I64, I64],
                                    py_int_list,
                                    vec![list, has_start, start_val, has_stop, stop_val, step_val],
                                )
                            } else {
                                let start = self.value_as(a[1], OBJ);
                                let stop = self.value_as(a[2], OBJ);
                                let step_val = self.asm.alloc_node(Const::I64(step));
                                self.py_int_list_call(
                                    "SliceStep",
                                    &[py_int_list, OBJ, OBJ, I64],
                                    py_int_list,
                                    vec![list, start, stop, step_val],
                                )
                            };
                        Value::deferred(node, py_int_list)
                    } else {
                        let res = self.op("Slice", &a, flow);
                        let list = self.value_as(res, py_int_list);
                        Value::deferred(list, py_int_list)
                    }
                } else if let Some(step) = step_const {
                    self.discard(a[3]);
                    let src = self.value_as(a[0], OBJ);
                    let start = self.value_as(a[1], OBJ);
                    let stop = self.value_as(a[2], OBJ);
                    let step_val = self.asm.alloc_node(Const::I64(step));
                    let node = self.raw(
                        "SliceStep",
                        &[OBJ, OBJ, OBJ, I64],
                        OBJ,
                        vec![src, start, stop, step_val],
                    );
                    Value::deferred(node, OBJ)
                } else {
                    self.op("Slice", &a, flow)
                }
            }
            Builtin::ListSliceSum if a.len() == 4 => {
                let step_const = slice_step_const(&args[3]).filter(|&s| s != 0);
                if a[0].ty == py_int_list || args[0].ty == ir::Type::ListInt {
                    if let Some(step) = step_const {
                        let list = self.value_as(a[0], py_int_list);
                        self.discard(a[3]);
                        let start_none = matches!(args[1].kind, E::None);
                        let stop_none = matches!(args[2].kind, E::None);
                        let sum_node =
                            if (start_none || a[1].ty == I64) && (stop_none || a[2].ty == I64) {
                                let has_start = self.asm.alloc_node(Const::Bool(!start_none));
                                let start_val = if start_none {
                                    self.asm.alloc_node(Const::I64(0))
                                } else {
                                    a[1].node
                                };
                                let has_stop = self.asm.alloc_node(Const::Bool(!stop_none));
                                let stop_val = if stop_none {
                                    self.asm.alloc_node(Const::I64(0))
                                } else {
                                    a[2].node
                                };
                                let step_val = self.asm.alloc_node(Const::I64(step));
                                self.py_int_list_call(
                                    "SliceSumSmall",
                                    &[py_int_list, Type::Bool, I64, Type::Bool, I64, I64],
                                    py_int,
                                    vec![list, has_start, start_val, has_stop, stop_val, step_val],
                                )
                            } else {
                                let start = self.value_as(a[1], OBJ);
                                let stop = self.value_as(a[2], OBJ);
                                let step_val = self.asm.alloc_node(Const::I64(step));
                                self.py_int_list_call(
                                    "SliceSumStep",
                                    &[py_int_list, OBJ, OBJ, I64],
                                    py_int,
                                    vec![list, start, stop, step_val],
                                )
                            };
                        if small {
                            let i64_node = self.convert(sum_node, py_int, I64);
                            Value::deferred(i64_node, I64)
                        } else {
                            Value::deferred(sum_node, py_int)
                        }
                    } else {
                        self.op("SliceSum", &a, flow)
                    }
                } else if let Some(step) = step_const {
                    self.discard(a[3]);
                    let src = self.value_as(a[0], OBJ);
                    let start = self.value_as(a[1], OBJ);
                    let stop = self.value_as(a[2], OBJ);
                    let step_val = self.asm.alloc_node(Const::I64(step));
                    let sum_node = self.raw(
                        "SliceSumStep",
                        &[OBJ, OBJ, OBJ, I64],
                        py_int,
                        vec![src, start, stop, step_val],
                    );
                    if small {
                        let i64_node = self.convert(sum_node, py_int, I64);
                        Value::deferred(i64_node, I64)
                    } else {
                        Value::deferred(sum_node, py_int)
                    }
                } else {
                    self.op("SliceSum", &a, flow)
                }
            }
            Builtin::StringIntList(_) if a.len() == 1 => {
                let res = self.op("DigitList", &a, flow);
                let list = self.value_as(res, py_int_list);
                Value::deferred(list, py_int_list)
            }
            Builtin::SysArgv if a.len() == 0 => {
                let obj_list = self.obj_list_type();
                let node = self.raw("Argv", &[], obj_list, vec![]);
                Value::deferred(node, obj_list)
            }
            Builtin::Print if a.len() == 1 => self.value_op("Print", &a),
            Builtin::Text(ir::TextOperation::StartsWith) if a.len() == 2 => {
                let matched = self.primitive_values("StartsWithValue", &a, Type::Bool);
                Value::deferred(matched, Type::Bool)
            }
            Builtin::Text(ir::TextOperation::Strip(mode)) if matches!(a.len(), 1 | 2) => {
                let text = self.value_as(a[0], OBJ);
                let chars = a
                    .get(1)
                    .map(|&v| self.value_as(v, OBJ))
                    .unwrap_or_else(|| self.none());
                let i32_type = Type::Int(cilly::Int::I32);
                let mode_node = self.asm.alloc_node(Const::I32(*mode as i32));
                let node = self.raw(
                    "Strip",
                    &[OBJ, OBJ, i32_type],
                    OBJ,
                    vec![text, chars, mode_node],
                );
                Value::deferred(node, OBJ)
            }
            Builtin::StringIter if a.len() == 1 => self.value_op("StringIter", &a),
            Builtin::TextOpen(mode @ (0 | 1)) if a.len() == 2 => {
                self.op(if *mode == 0 { "OpenRead" } else { "OpenWrite" }, &a, flow)
            }
            Builtin::TextEnter | Builtin::FileIterCheck if a.len() == 1 => {
                self.value_op("Enter", &a)
            }
            Builtin::TextRead if a.len() == 1 => self.op("Read", &a, flow),
            Builtin::TextWrite if a.len() == 2 => self.op("Write", &a, flow),
            Builtin::TextFlush if a.len() == 1 => self.op("Flush", &a, flow),
            Builtin::TextClose if a.len() == 1 => self.op("Close", &a, flow),
            Builtin::Split if a.len() == 1 => {
                let obj_list = self.obj_list_type();
                let node = self.primitive_values("Split", &a, obj_list);
                Value::deferred(node, obj_list)
            }
            Builtin::SplitIntSource(_) | Builtin::SplitTextSource { .. } if a.len() == 1 => a[0],
            Builtin::SplitTextLen if a.len() == 1 => {
                let count = self.primitive_values("SplitTextLen", &a, I64);
                Value::deferred(count, I64)
            }
            Builtin::SplitTextField(idx, _) if a.len() == 1 => {
                let text = self.value_as(a[0], OBJ);
                let i32_type = Type::Int(cilly::Int::I32);
                let idx_node = self.asm.alloc_node(Const::I32(*idx as i32));
                let node = self.raw(
                    "SplitTextField",
                    &[OBJ, i32_type],
                    OBJ,
                    vec![text, idx_node],
                );
                self.checked(node, flow)
            }
            Builtin::SplitIntField(idx, _) | Builtin::SplitIntCached(idx, _) if a.len() == 1 => {
                let text = self.value_as(a[0], OBJ);
                let i32_type = Type::Int(cilly::Int::I32);
                let idx_node = self.asm.alloc_node(Const::I32(*idx as i32));
                let node = self.raw("SplitIntField", &[OBJ, i32_type], OBJ, vec![text, idx_node]);
                self.checked(node, flow)
            }
            Builtin::SplitLines if a.len() == 1 => {
                let obj_list = self.obj_list_type();
                let node = self.primitive_values("SplitLines", &a, obj_list);
                Value::deferred(node, obj_list)
            }
            Builtin::Len if a.len() == 1 => {
                let obj_list = self.obj_list_type();
                let sim_ty = self.str_int_map_type();
                let py_dict = self.py_dict_type();
                let py_set = self.py_set_type();
                let ba_ty = self.py_byte_array_type();
                let length = if a[0].ty == py_int_list {
                    self.inline_int_list_len_val(a[0]).node
                } else if a[0].ty == obj_list {
                    self.raw("ListLength", &[obj_list], I64, vec![a[0].node])
                } else if a[0].ty == sim_ty {
                    self.str_int_map_call("Length", &[sim_ty], I64, vec![a[0].node])
                } else if a[0].ty == py_dict {
                    self.py_dict_call("Length", &[py_dict], I64, vec![a[0].node])
                } else if a[0].ty == py_set {
                    self.py_set_call("Length", &[py_set], I64, vec![a[0].node])
                } else if a[0].ty == ba_ty {
                    self.py_byte_array_call("Length", &[ba_ty], I64, vec![a[0].node])
                } else if args[0].ty == ir::Type::Bytes {
                    let bytes = self.value_as(a[0], OBJ);
                    self.raw("BytesLength", &[OBJ], I64, vec![bytes])
                } else if a[0].ty == Type::PlatformString || args[0].ty == ir::Type::Str {
                    let text = self.value_as(a[0], Type::PlatformString);
                    self.raw("StrLength", &[Type::PlatformString], I64, vec![text])
                } else {
                    self.primitive_values("LengthValue", &a, I64)
                };
                Value::deferred(length, I64)
            }
            Builtin::TryDigitSums(tables) if a.len() == 1 => {
                let mut flat = [0u8; 20];
                flat[..10].copy_from_slice(&tables[0]);
                flat[10..].copy_from_slice(&tables[1]);
                let table = self.bytes_literal(&flat);
                let text = self.value_as(a[0], OBJ);
                let packed = self.raw("TryDigitSums", &[OBJ, OBJ], I64, vec![text, table.node]);
                Value::deferred(packed, I64)
            }
            Builtin::IntBounded { .. } if a.len() == 1 => {
                if a[0].ty == I64 {
                    a[0]
                } else if small {
                    let unboxed = self.value_as(a[0], I64);
                    Value::deferred(unboxed, I64)
                } else {
                    a[0]
                }
            }
            Builtin::SequenceGetInBounds | Builtin::ListGetBoundedInBounds { .. }
                if a.len() == 2 =>
            {
                let obj_list = self.obj_list_type();
                let ba_ty = self.py_byte_array_type();
                // Fixed IR only uses this operation after establishing the index bounds.
                if a[0].ty == py_int_list || args[0].ty == ir::Type::ListInt {
                    if self.spec_mode && a[1].ty == I64 {
                        return Ok(self.spec_get_int_list_in_bounds(a[0], a[1]));
                    }
                    let list = self.value_as(a[0], py_int_list);
                    if small {
                        let node = if a[1].ty == I64 {
                            self.py_int_list_call(
                                "GetSmallInBoundsInt64",
                                &[py_int_list, I64],
                                I64,
                                vec![list, a[1].node],
                            )
                        } else {
                            let index = self.value_as(a[1], py_int);
                            self.py_int_list_call(
                                "GetInBoundsInt64",
                                &[py_int_list, py_int],
                                I64,
                                vec![list, index],
                            )
                        };
                        Value::deferred(node, I64)
                    } else {
                        let node = if a[1].ty == I64 {
                            self.py_int_list_call(
                                "GetSmallInBounds",
                                &[py_int_list, I64],
                                py_int,
                                vec![list, a[1].node],
                            )
                        } else {
                            let index = self.value_as(a[1], py_int);
                            self.py_int_list_call(
                                "GetInBounds",
                                &[py_int_list, py_int],
                                py_int,
                                vec![list, index],
                            )
                        };
                        Value::deferred(node, py_int)
                    }
                } else if a[0].ty == obj_list
                    || matches!(args[0].ty, ir::Type::List(_) | ir::Type::Tuple(_))
                {
                    let list = self.value_as(a[0], obj_list);
                    let node = if a[1].ty == I64 {
                        self.raw(
                            "ListGetInBounds",
                            &[obj_list, I64],
                            OBJ,
                            vec![list, a[1].node],
                        )
                    } else {
                        let index = self.value_as(a[1], py_int);
                        self.raw(
                            "ListGetInBoundsPyInt",
                            &[obj_list, py_int],
                            OBJ,
                            vec![list, index],
                        )
                    };
                    Value::deferred(node, OBJ)
                } else if args[0].ty == ir::Type::Bytes && a[1].ty == I64 {
                    let bytes = self.value_as(a[0], OBJ);
                    let node =
                        self.raw("BytesGetInBounds", &[OBJ, I64], I64, vec![bytes, a[1].node]);
                    Value::deferred(node, I64)
                } else if (a[0].ty == ba_ty || args[0].ty == ir::Type::ByteArray) && a[1].ty == I64
                {
                    let ba = self.value_as(a[0], ba_ty);
                    let node = self.py_byte_array_call(
                        "GetSmallInBounds",
                        &[ba_ty, I64],
                        I64,
                        vec![ba, a[1].node],
                    );
                    Value::deferred(node, I64)
                } else {
                    let (method, ty) = if a[1].ty == I64 {
                        ("GetSmallInBounds", I64)
                    } else {
                        ("GetInBounds", py_int)
                    };
                    let receiver = self.value_as(a[0], OBJ);
                    let index = self.value_as(a[1], ty);
                    let node = self.raw(method, &[OBJ, ty], OBJ, vec![receiver, index]);
                    Value::deferred(node, OBJ)
                }
            }
            Builtin::ListGet(_) | Builtin::ListGetBounded { .. } if a.len() == 2 => {
                if a[0].ty == py_int_list || args[0].ty == ir::Type::ListInt {
                    self.get_int_list_expr(a[0], a[1], Some(&args[1]), small, flow)
                } else {
                    self.get(a[0], a[1], flow)
                }
            }
            _ => {
                return Err(format!(
                    "unsupported builtin {:?}, {} operands",
                    std::mem::discriminant(b),
                    a.len()
                ));
            }
        })
    }
}
