//! Concrete CLR record class emission and layout metadata.
use super::*;

pub(super) struct RecordClassInfo {
    pub(super) class_ref: Interned<ClassRef>,
    /// `None` for a value-type record, which `Construct` builds by storing its fields.
    pub(super) ctor_ref: Option<Interned<MethodRef>>,
    pub(super) fields: Vec<Interned<FieldDesc>>,
    pub(super) field_types: Vec<Type>,
    /// The typed contiguous `list[C]` container, when the program qualifies.
    pub(super) list: Option<ListInfo>,
}

/// `__imre_list_C { C[] _items; int _count; }`: a reference class, so list aliasing
/// keeps Python semantics, with a contiguous typed element array.
#[derive(Clone, Copy)]
pub(super) struct ListInfo {
    pub(super) class_ref: Interned<ClassRef>,
    pub(super) element: Type,
    /// `.ctor(int capacity)`
    pub(super) ctor: Interned<MethodRef>,
    pub(super) items: Interned<FieldDesc>,
    pub(super) count: Interned<FieldDesc>,
    /// `static void Append(__imre_list_C, C)`
    pub(super) append: Interned<MethodRef>,
}

pub(super) fn emit_record_classes(
    asm: &mut Assembly,
    module: &ir::Module,
    support: Interned<cilly::IString>,
    runtime: Interned<ClassRef>,
    types: ManagedTypes,
    public: &[bool],
) -> Result<Vec<Option<RecordClassInfo>>> {
    let class_count = module.class_fields.len();
    if class_count == 0 {
        return Ok(Vec::new());
    }
    let mut eligible = vec![true; class_count];
    for c in 0..class_count {
        if c >= module.class_metadata.len()
            || module.class_metadata[c].fields.len() != module.class_fields[c].len()
        {
            eligible[c] = false;
            continue;
        }
        let subs = module.types.concrete_subclasses(c);
        if !subs.is_empty() {
            eligible[c] = false;
            for &sub in subs.iter() {
                if let ir::Type::Class(sub_id) = sub
                    && sub_id < class_count
                {
                    eligible[sub_id] = false;
                }
            }
        }
    }
    if !eligible.iter().any(|&flag| flag) {
        return Ok((0..class_count).map(|_| None).collect());
    }

    let typed_list = super::flat::analyze(module, &eligible);
    let list_refs: Vec<Option<Interned<ClassRef>>> = (0..class_count)
        .map(|c| {
            typed_list[c].then(|| {
                let name = asm.alloc_string(format!("__imre_list_{c}"));
                asm.alloc_class_ref(ClassRef::new(name, None, false, [].into()))
            })
        })
        .collect();
    let structs = super::flat::struct_classes(module, &typed_list, public);
    let pre_refs: Vec<Option<Interned<ClassRef>>> = (0..class_count)
        .map(|c| {
            if eligible[c] {
                let name = asm.alloc_string(format!("__imre_rec_{c}"));
                Some(asm.alloc_class_ref(ClassRef::new(name, None, structs[c], [].into())))
            } else {
                None
            }
        })
        .collect();

    let instance_name = asm.alloc_string("Imre.Managed.Instance");
    let instance_cref = asm.alloc_class_ref(ClassRef::new(
        instance_name,
        Some(support),
        false,
        [].into(),
    ));
    let instance_ty = Type::ClassRef(instance_cref);
    // Instance..ctor() is called with `call` (`MethodKind::Instance`); `OBJ` as the
    // implicit receiver slot satisfies cilly's typechecker for any subclass `this`, while PE
    // export strips `inputs()[0]` for `HASTHIS` signatures. Records keep no per-object name
    // or field map: the name is a per-class virtual override.
    let base_ctor_sig = asm.sig([OBJ], Type::Void);
    let base_ctor_ref = asm.new_methodref(
        instance_cref,
        ".ctor",
        base_ctor_sig,
        MethodKind::Instance,
        [],
    );
    let base_name_sig = asm.sig([instance_ty], Type::PlatformString);
    let base_name_ref = asm.new_methodref(
        instance_cref,
        "get_ClassName",
        base_name_sig,
        MethodKind::Virtual,
        [],
    );
    let base_pop_sig = asm.sig([instance_ty, OBJ], Type::Void);
    let base_pop_ref = asm.new_methodref(
        instance_cref,
        "PopulateFields",
        base_pop_sig,
        MethodKind::Virtual,
        [],
    );
    let add_field_sig = asm.sig([OBJ, Type::PlatformString, OBJ], Type::Void);
    let add_field_ref = asm.new_methodref(
        instance_cref,
        "AddField",
        add_field_sig,
        MethodKind::Static,
        [],
    );
    let py_int_ty = Type::ClassRef(types.py_int);
    let box_int_sig = asm.sig([py_int_ty], OBJ);
    let box_int_ref = asm.new_methodref(types.py_int, "Box", box_int_sig, MethodKind::Static, []);
    let box_bool_sig = asm.sig([Type::Bool], OBJ);
    let box_bool_ref = asm.new_methodref(runtime, "Boolean", box_bool_sig, MethodKind::Static, []);

    let value_type_name = asm.alloc_string("System.ValueType");
    let sys_runtime = asm.alloc_string("System.Runtime");
    let value_type_cref = asm.alloc_class_ref(ClassRef::new(
        value_type_name,
        Some(sys_runtime),
        false,
        [].into(),
    ));
    let mut out = Vec::with_capacity(class_count);
    for c in 0..class_count {
        let Some(rec_cref) = pre_refs[c] else {
            out.push(None);
            continue;
        };
        let rec_ty = Type::ClassRef(rec_cref);
        let ir_fields = &module.class_fields[c];
        let mut field_types = Vec::with_capacity(ir_fields.len());
        let mut def_fields = Vec::with_capacity(ir_fields.len());
        let mut field_descs = Vec::with_capacity(ir_fields.len());
        for (slot, &ir_ty) in ir_fields.iter().enumerate() {
            let clr_ty = match ir_ty {
                ir::Type::Int => py_int_ty,
                ir::Type::Bool => Type::Bool,
                ir::Type::Str => Type::PlatformString,
                ir::Type::ListInt => Type::ClassRef(types.py_int_list),
                ir::Type::List(_)
                    if let Some((other, true)) = super::flat::carried_class(module, ir_ty)
                        && let Some(list) = list_refs[other] =>
                {
                    Type::ClassRef(list)
                }
                ir::Type::List(_) | ir::Type::Tuple(_) => Type::ClassRef(types.obj_list),
                ir::Type::Dict(_) if is_str_int_dict(module, ir_ty) => {
                    Type::ClassRef(types.str_int_map)
                }
                ir::Type::Dict(_) => Type::ClassRef(types.py_dict),
                ir::Type::Set(_) => Type::ClassRef(types.py_set),
                ir::Type::ByteArray => Type::ClassRef(types.py_byte_array),
                ir::Type::Class(other) => pre_refs
                    .get(other)
                    .copied()
                    .flatten()
                    .map_or(OBJ, Type::ClassRef),
                _ => OBJ,
            };
            let fname = asm.alloc_string(format!("_f{slot}"));
            def_fields.push((clr_ty, fname, None));
            field_descs.push(asm.alloc_field(FieldDesc::new(rec_cref, fname, clr_ty)));
            field_types.push(clr_ty);
        }

        let class_name_interned = asm.alloc_string(format!("__imre_rec_{c}"));
        if structs[c] {
            asm.class_def(ClassDef::new(
                class_name_interned,
                true,
                0,
                Some(value_type_cref),
                def_fields,
                vec![],
                Access::Public,
                None,
                None,
                true,
            ))
            .map_err(|e| format!("record struct layout error: {e:?}"))?;
            let list = match list_refs[c] {
                Some(list_cref) => Some(emit_list_class(asm, list_cref, rec_ty, c)?),
                None => None,
            };
            out.push(Some(RecordClassInfo {
                class_ref: rec_cref,
                ctor_ref: None,
                fields: field_descs,
                field_types,
                list,
            }));
            continue;
        }
        let class_def_idx = asm
            .class_def(ClassDef::new(
                class_name_interned,
                false,
                0,
                Some(instance_cref),
                def_fields,
                vec![],
                Access::Public,
                None,
                None,
                true,
            ))
            .map_err(|e| format!("record class layout error: {e:?}"))?;

        let ctor_sig = asm.sig([rec_ty], Type::Void);
        let ctor_name = asm.alloc_string(".ctor");
        let this = asm.alloc_node(CILNode::LdArg(0));
        let call_base = asm.alloc_root(CILRoot::call(base_ctor_ref, [this]));
        let ret = asm.alloc_root(CILRoot::VoidRet);
        let ctor_def = MethodDef::new(
            Access::Public,
            class_def_idx,
            ctor_name,
            ctor_sig,
            MethodKind::Constructor,
            MethodImpl::MethodBody {
                blocks: vec![BasicBlock::new(vec![call_base, ret], 0, None)],
                locals: vec![],
            },
            vec![None],
        );
        let ctor_ref = asm.new_method(ctor_def).0;

        let name_sig = asm.sig([rec_ty], Type::PlatformString);
        let name_method = asm.alloc_string("get_ClassName");
        let qualified = asm.alloc_string(module.class_metadata[c].qualified_name.clone());
        let name_node = asm.alloc_node(Const::PlatformString(qualified));
        let name_ret = asm.alloc_root(CILRoot::Ret(name_node));
        let name_def = MethodDef::new(
            Access::Public,
            class_def_idx,
            name_method,
            name_sig,
            MethodKind::Virtual,
            MethodImpl::MethodBody {
                blocks: vec![BasicBlock::new(vec![name_ret], 0, None)],
                locals: vec![],
            },
            vec![None],
        )
        .with_override(base_name_ref);
        asm.new_method(name_def);

        let pop_sig = asm.sig([rec_ty, OBJ], Type::Void);
        let pop_name = asm.alloc_string("PopulateFields");
        let mut pop_roots = Vec::with_capacity(field_descs.len() + 1);
        for (slot, (&fdesc, &fty)) in field_descs.iter().zip(&field_types).enumerate() {
            let this = asm.alloc_node(CILNode::LdArg(0));
            let map = asm.alloc_node(CILNode::LdArg(1));
            let loaded = asm.ld_field(this, fdesc);
            let boxed = if fty == py_int_ty {
                asm.alloc_node(CILNode::call(box_int_ref, [loaded]))
            } else if fty == Type::Bool {
                asm.alloc_node(CILNode::call(box_bool_ref, [loaded]))
            } else {
                loaded
            };
            let py_field_name =
                asm.alloc_string(module.class_metadata[c].fields[slot].name.clone());
            let fname_node = asm.alloc_node(Const::PlatformString(py_field_name));
            pop_roots.push(asm.alloc_root(CILRoot::call(add_field_ref, [map, fname_node, boxed])));
        }
        pop_roots.push(asm.alloc_root(CILRoot::VoidRet));
        let pop_def = MethodDef::new(
            Access::Public,
            class_def_idx,
            pop_name,
            pop_sig,
            MethodKind::Virtual,
            MethodImpl::MethodBody {
                blocks: vec![BasicBlock::new(pop_roots, 0, None)],
                locals: vec![],
            },
            vec![None, None],
        )
        .with_override(base_pop_ref);
        asm.new_method(pop_def);

        let list = match list_refs[c] {
            Some(list_cref) => Some(emit_list_class(asm, list_cref, rec_ty, c)?),
            None => None,
        };
        out.push(Some(RecordClassInfo {
            class_ref: rec_cref,
            ctor_ref: Some(ctor_ref),
            fields: field_descs,
            field_types,
            list,
        }));
    }
    Ok(out)
}

fn emit_list_class(
    asm: &mut Assembly,
    list_cref: Interned<ClassRef>,
    element: Type,
    c: usize,
) -> Result<ListInfo> {
    let i32_ty = Type::Int(cilly::Int::I32);
    let list_ty = Type::ClassRef(list_cref);
    let elem_ty = asm.alloc_type(element);
    let array_ty = Type::PlatformArray {
        elem: elem_ty,
        dims: std::num::NonZeroU8::new(1).unwrap(),
    };
    let items_name = asm.alloc_string("_items");
    let count_name = asm.alloc_string("_count");
    let sys_runtime = asm.alloc_string("System.Runtime");
    let object_name = asm.alloc_string("System.Object");
    let object_cref = asm.alloc_class_ref(ClassRef::new(
        object_name,
        Some(sys_runtime),
        false,
        [].into(),
    ));
    let class_name = asm.alloc_string(format!("__imre_list_{c}"));
    let class_def = asm
        .class_def(ClassDef::new(
            class_name,
            false,
            0,
            Some(object_cref),
            vec![(array_ty, items_name, None), (i32_ty, count_name, None)],
            vec![],
            Access::Public,
            None,
            None,
            true,
        ))
        .map_err(|e| format!("record list layout error: {e:?}"))?;
    let items = asm.alloc_field(FieldDesc::new(list_cref, items_name, array_ty));
    let count = asm.alloc_field(FieldDesc::new(list_cref, count_name, i32_ty));

    // .ctor(int capacity): base(); _items = new C[capacity];
    let base_sig = asm.sig([OBJ], Type::Void);
    let base_ctor = asm.new_methodref(object_cref, ".ctor", base_sig, MethodKind::Instance, []);
    let ctor_sig = asm.sig([list_ty, i32_ty], Type::Void);
    let ctor_name = asm.alloc_string(".ctor");
    let this = asm.alloc_node(CILNode::LdArg(0));
    let call_base = asm.alloc_root(CILRoot::call(base_ctor, [this]));
    let capacity = asm.alloc_node(CILNode::LdArg(1));
    let array = asm.alloc_node(CILNode::NewArr {
        elem: elem_ty,
        len: capacity,
    });
    let this = asm.alloc_node(CILNode::LdArg(0));
    let set_items = asm.set_field(items, this, array);
    let ret = asm.alloc_root(CILRoot::VoidRet);
    let ctor = asm
        .new_method(MethodDef::new(
            Access::Public,
            class_def,
            ctor_name,
            ctor_sig,
            MethodKind::Constructor,
            MethodImpl::MethodBody {
                blocks: vec![BasicBlock::new(vec![call_base, set_items, ret], 0, None)],
                locals: vec![],
            },
            vec![None, None],
        ))
        .0;

    // static void Append(list l, C x):
    //   if (l._count == l._items.Length) { var n = new C[2 * len + 4]; Array.Copy(old, n, count); l._items = n; }
    //   l._items[l._count] = x; l._count += 1;
    let array_name = asm.alloc_string("System.Array");
    let array_cref = asm.alloc_class_ref(ClassRef::new(
        array_name,
        Some(sys_runtime),
        false,
        [].into(),
    ));
    let array_obj = Type::ClassRef(array_cref);
    let copy_sig = asm.sig([array_obj, array_obj, i32_ty], Type::Void);
    let copy = asm.new_methodref(array_cref, "Copy", copy_sig, MethodKind::Static, []);
    let ld_items = |asm: &mut Assembly| {
        let l = asm.alloc_node(CILNode::LdArg(0));
        asm.ld_field(l, items)
    };
    let ld_count = |asm: &mut Assembly| {
        let l = asm.alloc_node(CILNode::LdArg(0));
        asm.ld_field(l, count)
    };
    // block 0
    let cnt = ld_count(asm);
    let arr = ld_items(asm);
    let len = asm.alloc_node(CILNode::LdLen(arr));
    let full = asm.branch(1, 0, Some(BranchCond::Eq(cnt, len)));
    let to_store = asm.branch(2, 0, None);
    // block 1 (grow)
    let arr = ld_items(asm);
    let len = asm.alloc_node(CILNode::LdLen(arr));
    let two = asm.alloc_node(Const::I32(2));
    let four = asm.alloc_node(Const::I32(4));
    let doubled = asm.alloc_node(CILNode::BinOp(len, two, BinOp::Mul));
    let new_len = asm.alloc_node(CILNode::BinOp(doubled, four, BinOp::Add));
    let fresh = asm.alloc_node(CILNode::NewArr {
        elem: elem_ty,
        len: new_len,
    });
    let array_local = asm.alloc_type(array_ty);
    let save = asm.alloc_root(CILRoot::StLoc(0, fresh));
    let old = ld_items(asm);
    let new_ref = asm.alloc_node(CILNode::LdLoc(0));
    let cnt = ld_count(asm);
    // Upcasts for the verifier; the grow path is amortized.
    let array_obj_ty = asm.alloc_type(array_obj);
    let old = asm.alloc_node(CILNode::CheckedCast(old, array_obj_ty));
    let new_ref = asm.alloc_node(CILNode::CheckedCast(new_ref, array_obj_ty));
    let copy_root = asm.alloc_root(CILRoot::call(copy, [old, new_ref, cnt]));
    let this = asm.alloc_node(CILNode::LdArg(0));
    let new_ref = asm.alloc_node(CILNode::LdLoc(0));
    let replace = asm.set_field(items, this, new_ref);
    let grown = asm.branch(2, 0, None);
    // block 2 (store)
    let arr = ld_items(asm);
    let cnt = ld_count(asm);
    let x = asm.alloc_node(CILNode::LdArg(1));
    let store = asm.alloc_root(CILRoot::StElem {
        array: arr,
        index: cnt,
        value: x,
        elem: elem_ty,
    });
    let cnt = ld_count(asm);
    let one = asm.alloc_node(Const::I32(1));
    let next = asm.alloc_node(CILNode::BinOp(cnt, one, BinOp::Add));
    let this = asm.alloc_node(CILNode::LdArg(0));
    let bump = asm.set_field(count, this, next);
    let ret = asm.alloc_root(CILRoot::VoidRet);
    let append_name = asm.alloc_string("Append");
    let append_sig = asm.sig([list_ty, element], Type::Void);
    let append = asm
        .new_method(MethodDef::new(
            Access::Public,
            class_def,
            append_name,
            append_sig,
            MethodKind::Static,
            MethodImpl::MethodBody {
                blocks: vec![
                    BasicBlock::new(vec![full, to_store], 0, None),
                    BasicBlock::new(vec![save, copy_root, replace, grown], 1, None),
                    BasicBlock::new(vec![store, bump, ret], 2, None),
                ],
                locals: vec![(None, array_local)],
            },
            vec![None, None],
        ))
        .0;
    Ok(ListInfo {
        class_ref: list_cref,
        element,
        ctor,
        items,
        count,
        append,
    })
}

impl<'a> Body<'a> {
    /// The typed container for an IR `list[C]` type, if this program uses one.
    pub(super) fn typed_list(&self, ty: ir::Type) -> Option<ListInfo> {
        let (c, true) = super::flat::carried_class(self.module, ty)? else {
            return None;
        };
        self.record_classes.get(c)?.as_ref()?.list
    }

    /// The typed container whose CLR class is `ty`.
    pub(super) fn typed_list_of_clr(&self, ty: Type) -> Option<ListInfo> {
        let Type::ClassRef(cref) = ty else {
            return None;
        };
        self.record_classes
            .iter()
            .flatten()
            .filter_map(|rec| rec.list)
            .find(|list| list.class_ref == cref)
    }

    pub(super) fn typed_list_display(&mut self, list: ListInfo, args: &[Value]) -> Value {
        let ty = Type::ClassRef(list.class_ref);
        let cap = self.asm.alloc_node(Const::I32(args.len().max(4) as i32));
        let made = self.asm.alloc_node(CILNode::call(list.ctor, [cap]));
        let slot = self.save_as(made, ty);
        let value = self.temp_value(slot);
        for &arg in args {
            let elem = self.value_as(arg, list.element);
            let root = self
                .asm
                .alloc_root(CILRoot::call(list.append, [value.node, elem]));
            self.push(root);
        }
        value
    }

    pub(super) fn typed_list_len(&mut self, list: ListInfo, receiver: Value) -> Node {
        let object = self.value_as(receiver, Type::ClassRef(list.class_ref));
        let count = self.asm.ld_field(object, list.count);
        self.asm
            .int_cast(count, cilly::Int::I64, ExtendKind::SignExtend)
    }

    /// Evaluates a typed-list element read as the element's address (`ref C`).
    pub(super) fn eval_element_ref(&mut self, x: &Expr, flow: Flow) -> Result<Value> {
        let E::Builtin(b, args) = &x.kind else {
            return Err("element reference from a non-read".into());
        };
        let list = args
            .first()
            .and_then(|first| self.typed_list(first.ty))
            .ok_or("element reference from an untyped list")?;
        let a = self.eval_operands(args, flow)?;
        if a.len() != 2 {
            return Err("element reference arity".into());
        }
        Ok(self.typed_list_element(list, b, &a, flow, true))
    }

    /// `list[i]` on a typed record list, as a value or (`by_ref`) as the element's address.
    pub(super) fn typed_list_element(
        &mut self,
        list: ListInfo,
        b: &Builtin,
        a: &[Value],
        flow: Flow,
        by_ref: bool,
    ) -> Value {
        let list_ty = Type::ClassRef(list.class_ref);
        let i32_type = Type::Int(cilly::Int::I32);
        let elem = self.asm.alloc_type(list.element);
        let (items, index) = if matches!(
            b,
            Builtin::SequenceGetInBounds | Builtin::ListGetBoundedInBounds { .. }
        ) {
            // Checked IR establishes the bounds first.
            let receiver = self.value_as(a[0], list_ty);
            let items = self.asm.ld_field(receiver, list.items);
            let index = self.value_as(a[1], I64);
            let index = self
                .asm
                .int_cast(index, cilly::Int::I32, ExtendKind::SignExtend);
            (items, index)
        } else {
            let receiver = self.value_as(a[0], list_ty);
            let receiver = self.save_as(receiver, list_ty);
            let object = self.asm.ld_loc(receiver);
            let count = self.asm.ld_field(object, list.count);
            let resolved = if a[1].ty == I64 {
                self.raw(
                    "ResolveListIndex",
                    &[I64, i32_type],
                    i32_type,
                    vec![a[1].node, count],
                )
            } else {
                let py_int = self.py_int_type();
                let index = self.value_as(a[1], py_int);
                self.raw(
                    "ResolveListIndexPyInt",
                    &[py_int, i32_type],
                    i32_type,
                    vec![index, count],
                )
            };
            let index = self.save_as(resolved, i32_type);
            let index_node = self.asm.ld_loc(index);
            let zero = self.asm.alloc_node(Const::I32(0));
            let invalid = self
                .asm
                .alloc_node(CILNode::BinOp(index_node, zero, BinOp::Lt));
            let bad = self.block();
            let ok = self.block();
            self.branch(invalid, bad, ok);
            self.current = Some(bad);
            let err = self.raw("ListIndexOutOfRange", &[], OBJ, vec![]);
            self.fail_with(err, flow);
            self.current = Some(ok);
            let object = self.asm.ld_loc(receiver);
            let items = self.asm.ld_field(object, list.items);
            (items, self.asm.ld_loc(index))
        };
        if by_ref {
            let node = self.asm.ld_elem_addr(items, index, elem);
            Value::deferred(node, Type::Ref(elem))
        } else {
            let node = self.asm.alloc_node(CILNode::LdElem {
                array: items,
                index,
                elem,
            });
            Value::deferred(node, list.element)
        }
    }

    /// `len`, truth, `append` and indexed reads on a typed record list.
    pub(super) fn typed_list_builtin(
        &mut self,
        list: ListInfo,
        b: &Builtin,
        a: &[Value],
        flow: Flow,
    ) -> Result<Value> {
        let list_ty = Type::ClassRef(list.class_ref);
        Ok(match b {
            Builtin::Len if a.len() == 1 => Value::deferred(self.typed_list_len(list, a[0]), I64),
            Builtin::Bool if a.len() == 1 => {
                let truth = self.truth_value(a[0]);
                Value::deferred(truth, Type::Bool)
            }
            Builtin::Append if a.len() == 2 => {
                let receiver = self.value_as(a[0], list_ty);
                let elem = self.value_as(a[1], list.element);
                let root = self
                    .asm
                    .alloc_root(CILRoot::call(list.append, [receiver, elem]));
                self.push(root);
                Value::pure(self.none(), OBJ)
            }
            Builtin::SequenceGetInBounds
            | Builtin::ListGetBoundedInBounds { .. }
            | Builtin::ListGet(_)
            | Builtin::ListGetBounded { .. }
                if a.len() == 2 =>
            {
                self.typed_list_element(list, b, a, flow, false)
            }
            _ => {
                return Err(format!(
                    "unsupported typed list builtin {:?}",
                    std::mem::discriminant(b)
                ));
            }
        })
    }

    pub(super) fn record_layout(&mut self, class: usize) -> Node {
        let field = if let Some(&field) = self.statics.layouts.get(&class) {
            field
        } else {
            let owner = self.asm.main_module();
            let field = self.asm.add_static(
                OBJ,
                format!("_record_layout_{class}"),
                false,
                owner,
                None,
                true,
            );
            let metadata = &self.module.class_metadata[class];
            // Checked field names are identifiers, so they cannot contain a null character.
            let joined = metadata
                .fields
                .iter()
                .map(|field| field.name.as_str())
                .collect::<Vec<_>>()
                .join("\0");
            let name = self.text(&metadata.qualified_name);
            let fields = self.text(&joined);
            let layout = self.raw(
                "RecordLayout",
                &[Type::PlatformString; 2],
                OBJ,
                vec![name, fields],
            );
            let init = self.asm.set_static_field(field, layout);
            self.asm.add_cctor(&[init]);
            self.statics.layouts.insert(class, field);
            field
        };
        self.asm.alloc_node(CILNode::LdStaticField(field))
    }
    pub(super) fn class_field(&mut self, ty: ir::Type, index: usize) -> Result<(Node, Node)> {
        let ir::Type::Class(class) = ty else {
            return Err(format!("field on {ty:?}"));
        };
        let slot = i32::try_from(index).map_err(|_| "record layout is too large")?;
        let slot = self.asm.alloc_node(Const::I32(slot));
        Ok((self.record_layout(class), slot))
    }
}
