//! Concrete CLR record class emission and layout metadata.
use super::*;

pub(super) struct RecordClassInfo {
    pub(super) class_ref: Interned<ClassRef>,
    pub(super) ctor_ref: Interned<MethodRef>,
    pub(super) fields: Vec<Interned<FieldDesc>>,
    pub(super) field_types: Vec<Type>,
}

pub(super) fn emit_record_classes(
    asm: &mut Assembly,
    module: &ir::Module,
    support: Interned<cilly::IString>,
    runtime: Interned<ClassRef>,
    types: ManagedTypes,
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

    let pre_refs: Vec<Option<Interned<ClassRef>>> = (0..class_count)
        .map(|c| {
            if eligible[c] {
                let name = asm.alloc_string(format!("__imre_rec_{c}"));
                Some(asm.alloc_class_ref(ClassRef::new(name, None, false, [].into())))
            } else {
                None
            }
        })
        .collect();

    let instance_name = asm.alloc_string("Imre.Managed.Instance");
    let instance_cref =
        asm.alloc_class_ref(ClassRef::new(instance_name, Some(support), false, [].into()));
    let instance_ty = Type::ClassRef(instance_cref);
    // Instance..ctor() is called with `call` (`MethodKind::Instance`); `OBJ` as the
    // implicit receiver slot satisfies cilly's typechecker for any subclass `this`, while PE
    // export strips `inputs()[0]` for `HASTHIS` signatures. Records keep no per-object name
    // or field map: the name is a per-class virtual override.
    let base_ctor_sig = asm.sig([OBJ], Type::Void);
    let base_ctor_ref =
        asm.new_methodref(instance_cref, ".ctor", base_ctor_sig, MethodKind::Instance, []);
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
            let py_field_name = asm.alloc_string(module.class_metadata[c].fields[slot].name.clone());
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

        out.push(Some(RecordClassInfo {
            class_ref: rec_cref,
            ctor_ref,
            fields: field_descs,
            field_types,
        }));
    }
    Ok(out)
}

impl<'a> Body<'a> {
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
