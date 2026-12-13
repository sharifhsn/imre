//! Core CIL Body state, stack values, conversions, literals, and call helpers.
use super::*;

impl<'a> Body<'a> {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn new(
        asm: &'a mut Assembly,
        module: &'a ir::Module,
        runtime: Interned<ClassRef>,
        types: ManagedTypes,
        fields: RuntimeFields,
        record_classes: &'a [Option<RecordClassInfo>],
        methods: &'a [Interned<MethodRef>],
        method_params: &'a [Vec<Type>],
        method_returns: &'a [Type],
        method_can_fail: &'a [bool],
        method_returns_none: &'a [bool],
        spec_plans: &'a [Option<SpecFunctionInfo>],
        func_effects: &'a [FuncEffects],
        globals: &'a [Interned<StaticFieldDesc>],
        statics: &'a mut StaticValues,
        ranges: crate::ranges::RangeFacts<'a>,
        mut locals: Vec<Type>,
        ret_type: Type,
        spec_ret_val_ty: Type,
        can_fail: bool,
        returns_none: bool,
        has_try: bool,
        spec_mode: bool,
        spec_has_deopt: bool,
        spec_out_result_arg: Option<u32>,
    ) -> Self {
        let result_ty = if spec_mode || spec_out_result_arg.is_some() {
            spec_ret_val_ty
        } else {
            ret_type
        };
        let result = if result_ty == Type::Void || returns_none {
            None
        } else {
            let s = locals.len() as u32;
            locals.push(result_ty);
            Some(s)
        };
        let error = if can_fail || has_try {
            let s = locals.len() as u32;
            locals.push(OBJ);
            Some(s)
        } else {
            None
        };
        Self {
            asm,
            module,
            runtime,
            methods,
            method_params,
            method_returns,
            method_can_fail,
            method_returns_none,
            spec_plans,
            func_effects,
            globals,
            statics,
            types,
            fields,
            record_classes,
            ranges,
            ir_local_types: &[],
            locals,
            definitely_assigned: Vec::new(),
            local_aliases: LocalAliasInfo::default(),
            hoisted_int_lists: std::collections::HashMap::new(),
            ret_type,
            spec_ret_val_ty,
            can_fail,
            returns_none,
            spec_mode,
            spec_has_deopt,
            spec_deopt: None,
            spec_out_result_arg,
            result,
            error,
            invalid_fail_edge: false,
            blocks: vec![vec![]],
            current: Some(0),
        }
    }
    pub(super) fn finish(mut self, f: &'a ir::Function, public: bool) -> Result<MethodImpl> {
        self.ir_local_types = &f.locals;
        self.definitely_assigned = vec![false; f.locals.len()];
        for &p in &f.params {
            if let Some(flag) = self.definitely_assigned.get_mut(p) {
                *flag = true;
            }
        }
        self.local_aliases = compute_local_aliases(f, self.func_effects);
        let fail = if self.can_fail {
            self.block()
        } else {
            ROOT_FAIL_UNREACHABLE
        };
        let ret = self.block();
        self.spec_deopt = if self.spec_mode && self.spec_has_deopt {
            Some(self.block())
        } else {
            None
        };
        let flow = Flow {
            fail,
            ret,
            loop_targets: None,
            caught: None,
        };
        let py_int = self.py_int_type();
        for (i, slot) in f.params.iter().enumerate() {
            let arg = self.asm.alloc_node(CILNode::LdArg(i as u32));
            let target = self.locals[*slot];
            let arg = if public && (target == py_int || target == I64) {
                let parsed = self.from_object_py_int(arg);
                self.convert(parsed, py_int, target)
            } else if public {
                self.convert(arg, OBJ, target)
            } else {
                arg
            };
            self.store(*slot as u32, arg);
        }
        self.suite(&f.body, flow)?;
        if self.current.is_some() {
            if let Some(result_slot) = self.result {
                let default_ty = self.local_type(result_slot);
                if default_ty == OBJ {
                    let none = self.none();
                    self.store(result_slot, none);
                } else if default_ty == Type::PlatformString {
                    let null = self.asm.alloc_node(Const::Null(self.types.string_ref));
                    self.store(result_slot, null);
                } else if let Type::ClassRef(cref) = default_ty
                    && !self.asm[cref].is_valuetype()
                {
                    let null = self.asm.alloc_node(Const::Null(cref));
                    self.store(result_slot, null);
                } else if default_ty == Type::Bool {
                    let value = self.asm.alloc_node(Const::Bool(false));
                    self.store(result_slot, value);
                } else if default_ty == I64 {
                    let value = self.asm.alloc_node(Const::I64(0));
                    self.store(result_slot, value);
                } else {
                    let addr = self.asm.alloc_node(CILNode::LdLocA(result_slot));
                    let ty = self.asm.alloc_type(default_ty);
                    let clear = self.asm.init_obj(addr, ty);
                    self.push(clear);
                }
            }
            self.jump(flow.ret);
        }
        if self.invalid_fail_edge {
            return Err("internal error: infallible function emitted a failure edge".into());
        }
        if self.can_fail {
            self.current = Some(flow.fail);
            let node = self.asm.ld_loc(self.error.expect("fallible error slot"));
            let ret = self.asm.alloc_root(CILRoot::Ret(node));
            self.push(ret);
        }
        if let Some(deopt_bb) = self.spec_deopt {
            self.current = Some(deopt_bb);
            let deopt_ret = if self.ret_type == Type::Bool {
                let f = self.asm.alloc_node(Const::Bool(false));
                self.asm.alloc_root(CILRoot::Ret(f))
            } else {
                let sentinel = self
                    .asm
                    .alloc_node(CILNode::LdStaticField(self.fields.deopt_sentinel));
                self.asm.alloc_root(CILRoot::Ret(sentinel))
            };
            self.push(deopt_ret);
        }
        self.current = Some(flow.ret);
        let ret_root = if self.spec_mode || self.spec_out_result_arg.is_some() {
            if let Some(out_arg) = self.spec_out_result_arg {
                let result_slot = self.result.expect("spec out-result slot");
                let addr = self.asm.alloc_node(CILNode::LdArg(out_arg));
                let val = self.asm.ld_loc(result_slot);
                let stind = self.asm.alloc_root(CILRoot::StInd(Box::new((
                    addr,
                    val,
                    self.spec_ret_val_ty,
                    false,
                ))));
                self.push(stind);
                let ok = if self.ret_type == Type::Bool {
                    self.asm.alloc_node(Const::Bool(true))
                } else {
                    self.none()
                };
                self.asm.alloc_root(CILRoot::Ret(ok))
            } else if self.ret_type == Type::Void {
                self.asm.alloc_root(CILRoot::VoidRet)
            } else if self.ret_type == Type::Bool && self.returns_none {
                let t = self.asm.alloc_node(Const::Bool(true));
                self.asm.alloc_root(CILRoot::Ret(t))
            } else if let Some(result_slot) = self.result {
                let node = self.asm.ld_loc(result_slot);
                self.asm.alloc_root(CILRoot::Ret(node))
            } else {
                let null = self.none();
                self.asm.alloc_root(CILRoot::Ret(null))
            }
        } else if self.ret_type == Type::Void {
            self.asm.alloc_root(CILRoot::VoidRet)
        } else if let Some(result_slot) = self.result {
            let node = self.asm.ld_loc(result_slot);
            self.asm.alloc_root(CILRoot::Ret(node))
        } else {
            let null = self.none();
            self.asm.alloc_root(CILRoot::Ret(null))
        };
        self.push(ret_root);

        Ok(MethodImpl::MethodBody {
            blocks: self
                .blocks
                .into_iter()
                .enumerate()
                .map(|(i, r)| BasicBlock::new(r, i as u32, None))
                .collect(),
            locals: self
                .locals
                .into_iter()
                .map(|ty| (None, self.asm.alloc_type(ty)))
                .collect(),
        })
    }
    pub(super) fn slot(&mut self, ty: Type) -> Slot {
        let s = self.locals.len() as u32;
        self.locals.push(ty);
        s
    }
    pub(super) fn py_int_type(&self) -> Type {
        Type::ClassRef(self.types.py_int)
    }
    pub(super) fn py_int_list_type(&self) -> Type {
        Type::ClassRef(self.types.py_int_list)
    }
    pub(super) fn str_int_map_type(&self) -> Type {
        Type::ClassRef(self.types.str_int_map)
    }
    pub(super) fn py_dict_type(&self) -> Type {
        Type::ClassRef(self.types.py_dict)
    }
    pub(super) fn py_set_type(&self) -> Type {
        Type::ClassRef(self.types.py_set)
    }
    pub(super) fn py_byte_array_type(&self) -> Type {
        Type::ClassRef(self.types.py_byte_array)
    }
    pub(super) fn obj_list_type(&self) -> Type {
        Type::ClassRef(self.types.obj_list)
    }
    pub(super) fn is_str_int_dict(&self, ty: ir::Type) -> bool {
        is_str_int_dict(self.module, ty)
    }
    pub(super) fn local_type(&self, slot: Slot) -> Type {
        self.locals[slot as usize]
    }
    pub(super) fn value_type(&self, ty: ir::Type) -> Type {
        match ty {
            ir::Type::Int if self.spec_mode => I64,
            _ => managed_ir_type(self.module, ty, self.types, self.record_classes),
        }
    }
    pub(super) fn from_object_py_int(&mut self, value: Node) -> Node {
        let py_int = self.py_int_type();
        let sig = self.asm.sig([OBJ], py_int);
        let method =
            self.asm
                .new_methodref(self.types.py_int, "FromObject", sig, MethodKind::Static, []);
        self.asm.alloc_node(CILNode::call(method, [value]))
    }
    pub(super) fn from_object_py_int_list(&mut self, value: Node) -> Node {
        let py_int_list = self.py_int_list_type();
        let sig = self.asm.sig([OBJ], py_int_list);
        let method = self.asm.new_methodref(
            self.types.py_int_list,
            "FromObject",
            sig,
            MethodKind::Static,
            [],
        );
        self.asm.alloc_node(CILNode::call(method, [value]))
    }
    pub(super) fn from_object_str_int_map(&mut self, value: Node) -> Node {
        let str_int_map = self.str_int_map_type();
        let sig = self.asm.sig([OBJ], str_int_map);
        let method = self.asm.new_methodref(
            self.types.str_int_map,
            "FromObject",
            sig,
            MethodKind::Static,
            [],
        );
        self.asm.alloc_node(CILNode::call(method, [value]))
    }
    pub(super) fn convert(&mut self, value: Node, from: Type, to: Type) -> Node {
        if from == to {
            return value;
        }
        let py_int = self.py_int_type();
        let py_int_list = self.py_int_list_type();
        let str_int_map = self.str_int_map_type();
        let string_cref = self.types.string_ref;
        if let Type::Ref(inner) = from
            && self.asm[inner] == to
        {
            // An element reference into a typed list: load the record.
            return self.asm.load(value, inner);
        }
        match (from, to) {
            (Type::PlatformString, OBJ) => value,
            (OBJ, Type::PlatformString) => self.asm.checked_cast(value, string_cref),
            (Type::ClassRef(cref), Type::PlatformString) if cref == string_cref => value,
            (Type::PlatformString, Type::ClassRef(cref)) if cref == string_cref => value,
            (Type::ClassRef(cref), OBJ) if !self.asm[cref].is_valuetype() => value,
            (OBJ, to) if to == py_int_list => self.from_object_py_int_list(value),
            (OBJ, to) if to == str_int_map => self.from_object_str_int_map(value),
            (OBJ, Type::ClassRef(cref)) if !self.asm[cref].is_valuetype() => {
                self.asm.checked_cast(value, cref)
            }
            (Type::Bool, OBJ) => self.raw("Boolean", &[Type::Bool], OBJ, vec![value]),
            (OBJ, Type::Bool) => self.asm.unbox_any(value, Type::Bool),
            (I64, OBJ) => {
                let sig = self.asm.sig([I64], OBJ);
                let method =
                    self.asm
                        .new_methodref(self.types.py_int, "Box", sig, MethodKind::Static, []);
                self.asm.alloc_node(CILNode::call(method, [value]))
            }
            (from, OBJ) if from == py_int => {
                let sig = self.asm.sig([py_int], OBJ);
                let method =
                    self.asm
                        .new_methodref(self.types.py_int, "Box", sig, MethodKind::Static, []);
                self.asm.alloc_node(CILNode::call(method, [value]))
            }
            (OBJ, to) if to == py_int => {
                let sig = self.asm.sig([OBJ], py_int);
                let method = self.asm.new_methodref(
                    self.types.py_int,
                    "FromObject",
                    sig,
                    MethodKind::Static,
                    [],
                );
                self.asm.alloc_node(CILNode::call(method, [value]))
            }
            (OBJ, I64) => {
                let value = self.convert(value, OBJ, py_int);
                self.convert(value, py_int, I64)
            }
            (I64, to) if to == py_int => {
                let sig = self.asm.sig([I64], py_int);
                let method = self.asm.new_methodref(
                    self.types.py_int,
                    "FromInt64",
                    sig,
                    MethodKind::Static,
                    [],
                );
                self.asm.alloc_node(CILNode::call(method, [value]))
            }
            (from, I64) if from == py_int => {
                let sig = self.asm.sig([py_int], I64);
                let method = self.asm.new_methodref(
                    self.types.py_int,
                    "ToInt64",
                    sig,
                    MethodKind::Static,
                    [],
                );
                self.asm.alloc_node(CILNode::call(method, [value]))
            }
            (_, OBJ) => self.asm.box_value(value, from),
            (OBJ, _) => self.asm.unbox_any(value, to),
            _ => unreachable!("unexpected managed conversion from {from:?} to {to:?}"),
        }
    }
    pub(super) fn load_as(&mut self, slot: Slot, ty: Type) -> Node {
        let value = self.asm.ld_loc(slot);
        self.convert(value, self.local_type(slot), ty)
    }
    pub(super) fn value_as(&mut self, value: Value, ty: Type) -> Node {
        self.convert(value.node, value.ty, ty)
    }
    pub(super) fn local_value(&mut self, slot: Slot) -> Value {
        let node = self.asm.ld_loc(slot);
        Value::local(node, self.local_type(slot), slot)
    }
    pub(super) fn temp_value(&mut self, slot: Slot) -> Value {
        let node = self.asm.ld_loc(slot);
        Value::temp(node, self.local_type(slot), slot)
    }
    pub(super) fn materialize(&mut self, value: Value) -> Value {
        match value.kind {
            ValueKind::Pure | ValueKind::Temp(_) => value,
            ValueKind::Local(_) | ValueKind::Deferred => {
                let slot = self.save_as(value.node, value.ty);
                self.temp_value(slot)
            }
        }
    }
    pub(super) fn store_value(&mut self, dst: Slot, value: Value) {
        if value.kind == ValueKind::Local(dst) {
            return;
        }
        let dst_ty = self.local_type(dst);
        let value = if self.spec_mode {
            if dst_ty == I64 && value.ty != I64 {
                self.spec_unbox_int(value)
            } else if dst_ty == self.py_int_list_type() && value.ty != dst_ty {
                let converted = self.value_as(value, dst_ty);
                self.spec_check_int_list(Value::deferred(converted, dst_ty))
            } else {
                value
            }
        } else {
            value
        };
        let node = self.value_as(value, dst_ty);
        self.store(dst, node);
    }
    pub(super) fn discard(&mut self, value: Value) {
        if value.kind == ValueKind::Deferred {
            let pop = self.asm.alloc_root(CILRoot::Pop(value.node));
            self.push(pop);
        }
    }
    pub(super) fn block(&mut self) -> u32 {
        let id = self.blocks.len() as u32;
        self.blocks.push(vec![]);
        id
    }
    pub(super) fn push(&mut self, r: Root) {
        self.blocks[self.current.expect("open block") as usize].push(r)
    }
    pub(super) fn store(&mut self, s: Slot, n: Node) {
        let r = self.asm.st_loc(s, n);
        self.push(r)
    }
    pub(super) fn save_as(&mut self, n: Node, ty: Type) -> Slot {
        let s = self.slot(ty);
        self.store(s, n);
        s
    }
    pub(super) fn save(&mut self, n: Node) -> Slot {
        self.save_as(n, OBJ)
    }
    pub(super) fn copy(&mut self, dst: Slot, src: Slot) {
        let n = self.load_as(src, self.local_type(dst));
        self.store(dst, n)
    }
    pub(super) fn jump(&mut self, b: u32) {
        if b == ROOT_FAIL_UNREACHABLE {
            if self.current.is_some() {
                self.invalid_fail_edge = true;
                self.current = None;
            }
            return;
        }
        if self.current.is_some() {
            let r = self.asm.branch(b, 0, None);
            self.push(r);
            self.current = None;
        }
    }
    pub(super) fn branch(&mut self, cond: Node, yes: u32, no: u32) {
        if yes == ROOT_FAIL_UNREACHABLE || no == ROOT_FAIL_UNREACHABLE {
            if self.current.is_some() {
                self.invalid_fail_edge = true;
                self.current = None;
            }
            return;
        }
        let r = self.asm.branch(yes, 0, Some(BranchCond::True(cond)));
        self.push(r);
        self.jump(no)
    }
    pub(super) fn fail_with(&mut self, node: Node, flow: Flow) {
        if flow.fail == ROOT_FAIL_UNREACHABLE {
            self.invalid_fail_edge = true;
            self.current = None;
            return;
        }
        let error = self.error.expect("error slot");
        self.store(error, node);
        self.jump(flow.fail);
    }
    pub(super) fn fail_from(&mut self, slot: Slot, flow: Flow) {
        if flow.fail == ROOT_FAIL_UNREACHABLE {
            self.invalid_fail_edge = true;
            self.current = None;
            return;
        }
        let error = self.error.expect("error slot");
        self.copy(error, slot);
        self.jump(flow.fail);
    }
    pub(super) fn raw(&mut self, name: &str, types: &[Type], out: Type, args: Vec<Node>) -> Node {
        let sig = self.asm.sig(types, out);
        let r = self
            .asm
            .new_methodref(self.runtime, name, sig, MethodKind::Static, []);
        self.asm.alloc_node(CILNode::call(r, args))
    }
    pub(super) fn call_void(&mut self, name: &str, types: &[Type], args: Vec<Node>) {
        let sig = self.asm.sig(types, Type::Void);
        let r = self
            .asm
            .new_methodref(self.runtime, name, sig, MethodKind::Static, []);
        let call = self.asm.alloc_root(CILRoot::call(r, args));
        self.push(call);
    }
    pub(super) fn text(&mut self, s: &str) -> Node {
        let n = self.asm.ldstr(s);
        self.asm.alloc_node(n)
    }
    pub(super) fn string_value(&mut self, s: &str) -> Value {
        let node = self.text(s);
        Value::pure(node, Type::PlatformString)
    }
    pub(super) fn none(&mut self) -> Node {
        let object = ClassRef::object(self.asm);
        self.asm.alloc_node(Const::Null(object))
    }
    pub(super) fn nodes(&mut self, args: &[Slot]) -> Vec<Node> {
        args.iter().map(|&s| self.load_as(s, OBJ)).collect()
    }
    pub(super) fn value_nodes(&mut self, args: &[Value]) -> Vec<Node> {
        args.iter().map(|&v| self.value_as(v, OBJ)).collect()
    }
    pub(super) fn primitive(&mut self, name: &str, args: &[Slot], out: Type) -> Node {
        let nodes = self.nodes(args);
        self.raw(name, &vec![OBJ; args.len()], out, nodes)
    }
    pub(super) fn primitive_values(&mut self, name: &str, args: &[Value], out: Type) -> Node {
        let nodes = self.value_nodes(args);
        self.raw(name, &vec![OBJ; args.len()], out, nodes)
    }
    pub(super) fn checked(&mut self, n: Node, flow: Flow) -> Value {
        let s = self.save(n);
        let test = self.primitive("IsFailure", &[s], Type::Bool);
        let bad = self.block();
        let ok = self.block();
        self.branch(test, bad, ok);
        self.current = Some(bad);
        self.fail_from(s, flow);
        self.current = Some(ok);
        self.temp_value(s)
    }
    /// Check a runtime helper that returns `null` on success and a `Failure` on error.
    pub(super) fn checked_null_ok(&mut self, n: Node, flow: Flow) {
        let s = self.save(n);
        let loaded = self.asm.ld_loc(s);
        let null = self.none();
        let is_null = self.asm.alloc_node(CILNode::BinOp(loaded, null, BinOp::Eq));
        let bad = self.block();
        let ok = self.block();
        self.branch(is_null, ok, bad);
        self.current = Some(bad);
        self.fail_from(s, flow);
        self.current = Some(ok);
    }
    pub(super) fn op(&mut self, name: &str, args: &[Value], flow: Flow) -> Value {
        let n = self.primitive_values(name, args, OBJ);
        self.checked(n, flow)
    }
    /// Emit a helper whose return type carries a Python value only.
    pub(super) fn value_op(&mut self, name: &str, args: &[Value]) -> Value {
        let n = self.primitive_values(name, args, OBJ);
        Value::deferred(n, OBJ)
    }
    pub(super) fn integer(&mut self, value: &str) -> Value {
        if let Ok(small) = value.parse::<i64>() {
            let constant = self.asm.alloc_node(Const::I64(small));
            return Value::pure(constant, I64);
        }
        let ty = self.py_int_type();
        let field = if let Some(&field) = self.statics.integers.get(value) {
            field
        } else {
            // A CLR type initializer also covers callers of exported Python methods.
            let name = format!("_integer_{}", self.statics.integers.len());
            let owner = self.asm.main_module();
            let field = self.asm.add_static(ty, name, false, owner, None, true);
            let text = self.text(value);
            let sig = self.asm.sig([Type::PlatformString], ty);
            let method =
                self.asm
                    .new_methodref(self.types.py_int, "Parse", sig, MethodKind::Static, []);
            let integer = self.asm.alloc_node(CILNode::call(method, [text]));
            let init = self.asm.set_static_field(field, integer);
            self.asm.add_cctor(&[init]);
            self.statics.integers.insert(value.to_owned(), field);
            field
        };
        let node = self.asm.alloc_node(CILNode::LdStaticField(field));
        Value::pure(node, ty)
    }
    pub(super) fn bytes_literal(&mut self, data: &[u8]) -> Value {
        if data.is_empty() {
            let node = self.raw("EmptyBytes", &[], OBJ, vec![]);
            return Value::pure(node, OBJ);
        }
        let field = if let Some(&field) = self.statics.bytes.get(data) {
            field
        } else {
            let name = format!("_bytes_{}", self.statics.bytes.len());
            let owner = self.asm.main_module();
            let field = self.asm.add_static(OBJ, name, false, owner, None, true);
            let encoded = encode_base64(data);
            let text = self.text(&encoded);
            let bytes = self.raw("BytesFromBase64", &[Type::PlatformString], OBJ, vec![text]);
            let init = self.asm.set_static_field(field, bytes);
            self.asm.add_cctor(&[init]);
            self.statics.bytes.insert(data.to_vec(), field);
            field
        };
        let node = self.asm.alloc_node(CILNode::LdStaticField(field));
        Value::pure(node, OBJ)
    }
    pub(super) fn dict_literal(
        &mut self,
        entries: &[ir::DictEntry],
        ty: ir::Type,
        flow: Flow,
    ) -> Result<Value> {
        if self.is_str_int_dict(ty) {
            let sim_ty = self.str_int_map_type();
            let has_spread = entries.iter().any(|e| e.key.is_none());
            let n = if entries.is_empty() || has_spread {
                self.str_int_map_call("New", &[], sim_ty, vec![])
            } else {
                let i32_type = Type::Int(cilly::Int::I32);
                let cap = self.asm.alloc_node(Const::I32(entries.len() as i32));
                self.str_int_map_call("WithCapacity", &[i32_type], sim_ty, vec![cap])
            };
            let map = self.save_as(n, sim_ty);
            let map_val = self.temp_value(map);
            for entry in entries {
                if let Some(key) = &entry.key {
                    let [k, v] = self.eval_pair(key, &entry.value, flow)?;
                    self.emit_str_int_set(map_val, k, v);
                } else {
                    let mapping = self.eval(&entry.value, flow)?;
                    let src = self.value_as(mapping, OBJ);
                    self.str_int_map_call_void(
                        "UpdateObj",
                        &[sim_ty, OBJ],
                        vec![map_val.node, src],
                    );
                }
            }
            return Ok(map_val);
        }
        let py_dict = self.py_dict_type();
        let n = self.py_dict_call("New", &[], py_dict, vec![]);
        let dict = self.save_as(n, py_dict);
        let dict_val = self.temp_value(dict);
        for entry in entries {
            if let Some(key) = &entry.key {
                let [k, v] = self.eval_pair(key, &entry.value, flow)?;
                let k_obj = self.value_as(k, OBJ);
                let v_obj = self.value_as(v, OBJ);
                self.py_dict_call_void(
                    "SetObj",
                    &[py_dict, OBJ, OBJ],
                    vec![dict_val.node, k_obj, v_obj],
                );
            } else {
                let mapping = self.eval(&entry.value, flow)?;
                let update = self.primitive_values("DictUpdate", &[dict_val, mapping], OBJ);
                let pop = self.asm.alloc_root(CILRoot::Pop(update));
                self.push(pop);
            }
        }
        Ok(dict_val)
    }
    pub(super) fn set_literal(&mut self, values: &[Expr], flow: Flow) -> Result<Value> {
        let py_set = self.py_set_type();
        let n = self.py_set_call("New", &[], py_set, vec![]);
        let set = self.save_as(n, py_set);
        let set_val = self.temp_value(set);
        for item in values {
            if let Some(spread) = item.spread_operand() {
                let source = self.eval(spread, flow)?;
                let update = self.primitive_values("SetUpdate", &[set_val, source], OBJ);
                let pop = self.asm.alloc_root(CILRoot::Pop(update));
                self.push(pop);
            } else {
                let elem = self.eval(item, flow)?;
                let elem_obj = self.value_as(elem, OBJ);
                self.py_set_call_void("AddItem", &[py_set, OBJ], vec![set_val.node, elem_obj]);
            }
        }
        Ok(set_val)
    }
    pub(super) fn instance_check(&mut self, value: Value, kind: ir::InstanceType) -> Result<Node> {
        Ok(match kind {
            ir::InstanceType::Exception(k) => {
                let name = self.string_value(exception_name(k)?);
                self.primitive_values("IsExceptionValue", &[value, name], Type::Bool)
            }
            ir::InstanceType::Exact(ir::Type::Str) | ir::InstanceType::ExactText => {
                self.primitive_values("IsStrValue", &[value], Type::Bool)
            }
            ir::InstanceType::Exact(ir::Type::Bytes) => {
                self.primitive_values("IsBytesValue", &[value], Type::Bool)
            }
            ir::InstanceType::Exact(ir::Type::ByteArray) => {
                self.primitive_values("IsByteArrayValue", &[value], Type::Bool)
            }
            ir::InstanceType::Exact(ir::Type::Int) => {
                self.primitive_values("IsIntValue", &[value], Type::Bool)
            }
            ir::InstanceType::Exact(ir::Type::Bool) => {
                self.primitive_values("IsBoolValue", &[value], Type::Bool)
            }
            ir::InstanceType::Exact(ir::Type::None) => {
                self.primitive_values("IsNoneValue", &[value], Type::Bool)
            }
            ir::InstanceType::List | ir::InstanceType::Tuple => {
                self.primitive_values("IsListValue", &[value], Type::Bool)
            }
            ir::InstanceType::Dict => self.primitive_values("IsDictValue", &[value], Type::Bool),
            ir::InstanceType::Set => self.primitive_values("IsSetValue", &[value], Type::Bool),
            _ => return Err("unsupported isinstance target".into()),
        })
    }
    pub(super) fn py_int_call(
        &mut self,
        name: &str,
        types: &[Type],
        out: Type,
        args: Vec<Node>,
    ) -> Node {
        let signature = self.asm.sig(types, out);
        let method =
            self.asm
                .new_methodref(self.types.py_int, name, signature, MethodKind::Static, []);
        self.asm.alloc_node(CILNode::call(method, args))
    }
    pub(super) fn py_int_list_call(
        &mut self,
        name: &str,
        types: &[Type],
        out: Type,
        args: Vec<Node>,
    ) -> Node {
        let signature = self.asm.sig(types, out);
        let method = self.asm.new_methodref(
            self.types.py_int_list,
            name,
            signature,
            MethodKind::Static,
            [],
        );
        self.asm.alloc_node(CILNode::call(method, args))
    }
    pub(super) fn py_int_list_call_void(&mut self, name: &str, types: &[Type], args: Vec<Node>) {
        let signature = self.asm.sig(types, Type::Void);
        let method = self.asm.new_methodref(
            self.types.py_int_list,
            name,
            signature,
            MethodKind::Static,
            [],
        );
        let call = self.asm.alloc_root(CILRoot::call(method, args));
        self.push(call);
    }
    pub(super) fn str_int_map_call(
        &mut self,
        name: &str,
        types: &[Type],
        out: Type,
        args: Vec<Node>,
    ) -> Node {
        let signature = self.asm.sig(types, out);
        let method = self.asm.new_methodref(
            self.types.str_int_map,
            name,
            signature,
            MethodKind::Static,
            [],
        );
        self.asm.alloc_node(CILNode::call(method, args))
    }
    pub(super) fn str_int_map_call_void(&mut self, name: &str, types: &[Type], args: Vec<Node>) {
        let signature = self.asm.sig(types, Type::Void);
        let method = self.asm.new_methodref(
            self.types.str_int_map,
            name,
            signature,
            MethodKind::Static,
            [],
        );
        let call = self.asm.alloc_root(CILRoot::call(method, args));
        self.push(call);
    }
    pub(super) fn py_dict_call(
        &mut self,
        name: &str,
        types: &[Type],
        out: Type,
        args: Vec<Node>,
    ) -> Node {
        let signature = self.asm.sig(types, out);
        let method =
            self.asm
                .new_methodref(self.types.py_dict, name, signature, MethodKind::Static, []);
        self.asm.alloc_node(CILNode::call(method, args))
    }
    pub(super) fn py_dict_call_void(&mut self, name: &str, types: &[Type], args: Vec<Node>) {
        let signature = self.asm.sig(types, Type::Void);
        let method =
            self.asm
                .new_methodref(self.types.py_dict, name, signature, MethodKind::Static, []);
        let call = self.asm.alloc_root(CILRoot::call(method, args));
        self.push(call);
    }
    pub(super) fn py_set_call(
        &mut self,
        name: &str,
        types: &[Type],
        out: Type,
        args: Vec<Node>,
    ) -> Node {
        let signature = self.asm.sig(types, out);
        let method =
            self.asm
                .new_methodref(self.types.py_set, name, signature, MethodKind::Static, []);
        self.asm.alloc_node(CILNode::call(method, args))
    }
    pub(super) fn py_set_call_void(&mut self, name: &str, types: &[Type], args: Vec<Node>) {
        let signature = self.asm.sig(types, Type::Void);
        let method =
            self.asm
                .new_methodref(self.types.py_set, name, signature, MethodKind::Static, []);
        let call = self.asm.alloc_root(CILRoot::call(method, args));
        self.push(call);
    }
    pub(super) fn py_byte_array_call(
        &mut self,
        name: &str,
        types: &[Type],
        out: Type,
        args: Vec<Node>,
    ) -> Node {
        let signature = self.asm.sig(types, out);
        let method = self.asm.new_methodref(
            self.types.py_byte_array,
            name,
            signature,
            MethodKind::Static,
            [],
        );
        self.asm.alloc_node(CILNode::call(method, args))
    }
    pub(super) fn py_byte_array_call_void(&mut self, name: &str, types: &[Type], args: Vec<Node>) {
        let signature = self.asm.sig(types, Type::Void);
        let method = self.asm.new_methodref(
            self.types.py_byte_array,
            name,
            signature,
            MethodKind::Static,
            [],
        );
        let call = self.asm.alloc_root(CILRoot::call(method, args));
        self.push(call);
    }
    pub(super) fn ensure_reusable_str_int_map(&mut self, receiver: Value) -> Value {
        let sim_ty = self.str_int_map_type();
        if receiver.ty == sim_ty {
            if receiver.kind == ValueKind::Deferred {
                self.materialize(receiver)
            } else {
                receiver
            }
        } else {
            let converted = self.value_as(receiver, sim_ty);
            let slot = self.save_as(converted, sim_ty);
            self.temp_value(slot)
        }
    }
    pub(super) fn emit_str_int_set(&mut self, tbl: Value, key: Value, val: Value) {
        let sim_ty = self.str_int_map_type();
        let map = self.value_as(tbl, sim_ty);
        let key_str = self.value_as(key, Type::PlatformString);
        if val.ty == I64 {
            self.str_int_map_call_void(
                "SetInt64",
                &[sim_ty, Type::PlatformString, I64],
                vec![map, key_str, val.node],
            );
        } else {
            let py_int = self.py_int_type();
            let v = self.value_as(val, py_int);
            self.str_int_map_call_void(
                "SetPyInt",
                &[sim_ty, Type::PlatformString, py_int],
                vec![map, key_str, v],
            );
        }
    }
    pub(super) fn get_str_int_map(
        &mut self,
        receiver: Value,
        key: Value,
        small: bool,
        flow: Flow,
    ) -> Value {
        let sim_ty = self.str_int_map_type();
        let py_int = self.py_int_type();
        let i32_type = Type::Int(cilly::Int::I32);
        let map = self.ensure_reusable_str_int_map(receiver);
        let key_str_val = if key.ty == Type::PlatformString && key.kind != ValueKind::Deferred {
            key
        } else {
            let s = self.value_as(key, Type::PlatformString);
            let slot = self.save_as(s, Type::PlatformString);
            self.temp_value(slot)
        };
        let found = self.str_int_map_call(
            "FindIndex",
            &[sim_ty, Type::PlatformString],
            i32_type,
            vec![map.node, key_str_val.node],
        );
        let idx_slot = self.save_as(found, i32_type);
        let idx_node = self.asm.ld_loc(idx_slot);
        let zero = self.asm.alloc_node(Const::I32(0));
        let missing = self
            .asm
            .alloc_node(CILNode::BinOp(idx_node, zero, BinOp::Lt));
        let bad = self.block();
        let ok = self.block();
        self.branch(missing, bad, ok);
        self.current = Some(bad);
        let err = self.str_int_map_call(
            "KeyError",
            &[Type::PlatformString],
            OBJ,
            vec![key_str_val.node],
        );
        self.fail_with(err, flow);
        self.current = Some(ok);
        let idx_ok = self.asm.ld_loc(idx_slot);
        if small {
            let node = self.str_int_map_call(
                "GetValueAtInt64",
                &[sim_ty, i32_type],
                I64,
                vec![map.node, idx_ok],
            );
            Value::deferred(node, I64)
        } else {
            let node = self.str_int_map_call(
                "GetValueAtPyInt",
                &[sim_ty, i32_type],
                py_int,
                vec![map.node, idx_ok],
            );
            Value::deferred(node, py_int)
        }
    }
    pub(super) fn emit_dict_contains(
        &mut self,
        dict_ty: ir::Type,
        key: Value,
        dict: Value,
    ) -> Node {
        let sim_ty = self.str_int_map_type();
        let py_dict = self.py_dict_type();
        if dict.ty == sim_ty || self.is_str_int_dict(dict_ty) {
            if key.ty == Type::PlatformString {
                let map = self.value_as(dict, sim_ty);
                return self.str_int_map_call(
                    "ContainsKeyStr",
                    &[sim_ty, Type::PlatformString],
                    Type::Bool,
                    vec![map, key.node],
                );
            }
        } else if dict.ty == py_dict {
            let key_obj = self.value_as(key, OBJ);
            return self.py_dict_call(
                "ContainsKeyObj",
                &[py_dict, OBJ],
                Type::Bool,
                vec![dict.node, key_obj],
            );
        }
        self.primitive_values("DictContainsValue", &[key, dict], Type::Bool)
    }
    pub(super) fn emit_set_contains(&mut self, set_ty: ir::Type, key: Value, set: Value) -> Node {
        let py_set = self.py_set_type();
        if set.ty == py_set || matches!(set_ty, ir::Type::Set(_)) {
            let s = self.value_as(set, py_set);
            let k = self.value_as(key, OBJ);
            self.py_set_call("ContainsItem", &[py_set, OBJ], Type::Bool, vec![s, k])
        } else {
            self.primitive_values("SetContainsValue", &[key, set], Type::Bool)
        }
    }
    pub(super) fn ensure_reusable_int_list(&mut self, receiver: Value) -> Value {
        let py_int_list = self.py_int_list_type();
        if receiver.ty == py_int_list {
            if receiver.kind == ValueKind::Deferred {
                self.materialize(receiver)
            } else {
                receiver
            }
        } else {
            let converted = self.value_as(receiver, py_int_list);
            let slot = self.save_as(converted, py_int_list);
            self.temp_value(slot)
        }
    }
    pub(super) fn get_int_list(
        &mut self,
        receiver: Value,
        index: Value,
        small: bool,
        flow: Flow,
    ) -> Value {
        self.get_int_list_expr(receiver, index, None, small, flow)
    }
    pub(super) fn get_int_list_expr(
        &mut self,
        receiver: Value,
        index: Value,
        index_expr: Option<&Expr>,
        small: bool,
        flow: Flow,
    ) -> Value {
        if self.spec_mode && index.ty == I64 {
            let nonneg = is_nonneg_expr(index_expr, &self.ranges);
            let is_zero = const_i64(index_expr) == Some(0);
            return self.spec_get_int_list(receiver, index, nonneg, is_zero, flow);
        }
        let py_int_list = self.py_int_list_type();
        let py_int = self.py_int_type();
        let i32_type = Type::Int(cilly::Int::I32);
        let list = self.ensure_reusable_int_list(receiver);
        let resolved = if index.ty == I64 {
            self.py_int_list_call(
                "ResolveIndex",
                &[py_int_list, I64],
                i32_type,
                vec![list.node, index.node],
            )
        } else {
            let idx = self.value_as(index, py_int);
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
        let err = self.py_int_list_call("IndexOutOfRange", &[], OBJ, vec![]);
        self.fail_with(err, flow);
        self.current = Some(ok);
        let idx_ok = self.asm.ld_loc(idx_slot);
        if small {
            let node = self.py_int_list_call(
                "GetUnsafeInt64",
                &[py_int_list, i32_type],
                I64,
                vec![list.node, idx_ok],
            );
            Value::deferred(node, I64)
        } else {
            let node = self.py_int_list_call(
                "GetUnsafe",
                &[py_int_list, i32_type],
                py_int,
                vec![list.node, idx_ok],
            );
            Value::deferred(node, py_int)
        }
    }
    pub(super) fn integer_operator(&mut self, name: &str, args: &[Value], result: Type) -> Node {
        let ty = self.py_int_type();
        let args = args
            .iter()
            .map(|&arg| self.value_as(arg, ty))
            .collect::<Vec<_>>();
        self.py_int_call(name, &vec![ty; args.len()], result, args)
    }
    pub(super) fn integer_arithmetic(&mut self, name: &str, args: &[Value]) -> Value {
        let ty = self.py_int_type();
        let value = self.integer_operator(name, args, ty);
        Value::deferred(value, ty)
    }
    pub(super) fn integer_checked_op(&mut self, name: &str, args: &[Value], flow: Flow) -> Value {
        let ty = self.py_int_type();
        let nodes = args
            .iter()
            .map(|&arg| self.value_as(arg, ty))
            .collect::<Vec<_>>();
        let n = self.raw(name, &vec![ty; nodes.len()], OBJ, nodes);
        self.checked(n, flow)
    }
    pub(super) fn get(&mut self, receiver: Value, index: Value, flow: Flow) -> Value {
        if receiver.ty == self.py_int_list_type() {
            return self.get_int_list(receiver, index, false, flow);
        }
        if receiver.ty == self.obj_list_type() {
            let list_ty = self.obj_list_type();
            let value = if index.ty == I64 {
                self.raw(
                    "ListGetSmallAt",
                    &[list_ty, I64],
                    OBJ,
                    vec![receiver.node, index.node],
                )
            } else {
                let ty = self.py_int_type();
                let index = self.value_as(index, ty);
                self.raw("ListGetAt", &[list_ty, ty], OBJ, vec![receiver.node, index])
            };
            return self.checked(value, flow);
        }
        let receiver = self.value_as(receiver, OBJ);
        let value = if index.ty == I64 {
            self.raw("GetSmallAt", &[OBJ, I64], OBJ, vec![receiver, index.node])
        } else {
            let ty = self.py_int_type();
            let index = self.value_as(index, ty);
            self.raw("GetAt", &[OBJ, ty], OBJ, vec![receiver, index])
        };
        self.checked(value, flow)
    }
    pub(super) fn call(&mut self, index: usize, values: &[Value], flow: Flow) -> Value {
        if self.spec_mode
            && let Some(val) = self.spec_call(index, values, flow)
        {
            return val;
        }
        let args = values
            .iter()
            .zip(&self.method_params[index])
            .map(|(&value, &ty)| self.value_as(value, ty))
            .collect::<Vec<_>>();
        let ret_ty = self.method_returns[index];
        let declared = self.asm[self.methods[index]].sig();
        if self.asm[declared].inputs().len() > self.method_params[index].len() {
            // Typed fallible return: `object` failure status plus a `ref T` result.
            let mut args = args;
            let out = self.slot(ret_ty);
            args.push(self.asm.alloc_node(CILNode::LdLocA(out)));
            let n = self
                .asm
                .alloc_node(CILNode::call(self.methods[index], args));
            self.checked_null_ok(n, flow);
            return self.temp_value(out);
        }
        if !self.method_can_fail[index] {
            if ret_ty == Type::Void {
                let call = self
                    .asm
                    .alloc_root(CILRoot::call(self.methods[index], args));
                self.push(call);
                return Value::pure(self.none(), OBJ);
            }
            let n = self
                .asm
                .alloc_node(CILNode::call(self.methods[index], args));
            return Value::deferred(n, ret_ty);
        }
        let n = self
            .asm
            .alloc_node(CILNode::call(self.methods[index], args));
        if self.method_returns_none[index] {
            self.checked_null_ok(n, flow);
            Value::pure(self.none(), OBJ)
        } else {
            self.checked(n, flow)
        }
    }
    pub(super) fn arguments(&mut self, args: &ir::CallArgs, flow: Flow) -> Result<Vec<Value>> {
        if args.order.len() != args.values.len() {
            return Err("unsupported argument binding".into());
        }
        let reordered = args.order.iter().enumerate().any(|(i, &idx)| i != idx);
        let mut vals = self.eval_operands(&args.values, flow)?;
        if reordered {
            for val in &mut vals {
                if val.kind == ValueKind::Deferred {
                    *val = self.materialize(*val);
                }
            }
        }
        Ok(args.order.iter().map(|i| vals[*i]).collect())
    }
    pub(super) fn eval_operands(&mut self, values: &[Expr], flow: Flow) -> Result<Vec<Value>> {
        let mut out = Vec::with_capacity(values.len());
        for (i, expr) in values.iter().enumerate() {
            let mut val = self.eval(expr, flow)?;
            let rest = &values[i + 1..];
            let needs_spill = match val.kind {
                ValueKind::Pure | ValueKind::Temp(_) => false,
                ValueKind::Local(_) => rest.iter().any(expr_mutates_local),
                ValueKind::Deferred => rest.iter().any(|next| !self.is_inline_expr_in_mode(next)),
            };
            if needs_spill {
                val = self.materialize(val);
            }
            out.push(val);
        }
        Ok(out)
    }
    pub(super) fn eval_pair(&mut self, a: &Expr, b: &Expr, flow: Flow) -> Result<[Value; 2]> {
        let mut first = self.eval(a, flow)?;
        let needs_spill = match first.kind {
            ValueKind::Pure | ValueKind::Temp(_) => false,
            ValueKind::Local(_) => expr_mutates_local(b),
            ValueKind::Deferred => !self.is_inline_expr_in_mode(b),
        };
        if needs_spill {
            first = self.materialize(first);
        }
        let second = self.eval(b, flow)?;
        Ok([first, second])
    }
    pub(super) fn list(&mut self, args: &[Value]) -> Value {
        let list_ty = self.obj_list_type();
        if args.is_empty() {
            let n = self.raw("ListNew", &[], list_ty, vec![]);
            return Value::deferred(n, list_ty);
        }
        let i32_type = Type::Int(cilly::Int::I32);
        let cap = self.asm.alloc_node(Const::I32(args.len() as i32));
        let n = self.raw("ListWithCapacity", &[i32_type], list_ty, vec![cap]);
        let list = self.save_as(n, list_ty);
        let list_val = self.temp_value(list);
        for &arg in args {
            let elem = self.value_as(arg, OBJ);
            self.call_void("ListAppend", &[list_ty, OBJ], vec![list_val.node, elem]);
        }
        list_val
    }
    pub(super) fn int_list(&mut self, args: &[Value]) -> Value {
        let py_int_list = self.py_int_list_type();
        if args.is_empty() {
            let n = self.py_int_list_call("New", &[], py_int_list, vec![]);
            return Value::deferred(n, py_int_list);
        }
        let i32_type = Type::Int(cilly::Int::I32);
        let cap = self.asm.alloc_node(Const::I32(args.len() as i32));
        let n = self.py_int_list_call("WithCapacity", &[i32_type], py_int_list, vec![cap]);
        let list = self.save_as(n, py_int_list);
        let list_val = self.temp_value(list);
        let py_int = self.py_int_type();
        for &arg in args {
            let recv = self.value_as(list_val, py_int_list);
            if arg.ty == I64 {
                self.py_int_list_call_void(
                    "AppendInt64",
                    &[py_int_list, I64],
                    vec![recv, arg.node],
                );
            } else {
                let elem = self.value_as(arg, py_int);
                self.py_int_list_call_void("AppendPyInt", &[py_int_list, py_int], vec![recv, elem]);
            }
        }
        list_val
    }
}
