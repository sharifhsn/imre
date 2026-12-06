//! Emit Imre's fixed, checked module graph through the standalone cilly library.
use crate::ir::{self, Builtin, Expr, ExprKind as E, Statement as S};
use cilly::{
    Access, Assembly, BasicBlock, BranchCond, CILNode, CILRoot, ClassDef, ClassRef, Const,
    DotnetRuntime, FieldDesc, Interned, MethodDef, MethodImpl, MethodRef, StaticFieldDesc, Type,
    cilnode::{BinOp, ExtendKind, MethodKind},
    pe_exporter::export::ExportOptions,
};
use ruff_python_ast::{self as ast, Stmt};
use ruff_text_size::Ranged;
use std::collections::HashMap;
use std::path::Path;

type Result<T> = std::result::Result<T, String>;
type Node = Interned<CILNode>;
type Root = Interned<CILRoot>;
type Slot = u32;
const OBJ: Type = Type::PlatformObject;
const I64: Type = Type::Int(cilly::Int::I64);
const ROOT_FAIL_UNREACHABLE: u32 = u32::MAX;

/// Compile a checked file graph to a .NET application image.
pub fn compile_application(
    entry: &Path,
    root: Option<&Path>,
    name: &str,
    options: &crate::CompileOptions,
) -> Result<Vec<u8>> {
    let mut image = None;
    crate::object_fallback(
        None,
        crate::ProgramEntry::File(entry, root),
        options,
        Default::default(),
        None,
        |graph, cache, err| {
            graph.session.explicit_check = true;
            let mut program = crate::checked_lower_with(graph, cache, err)?;
            if let crate::CheckedProgram::Native(fixed) = &mut program {
                fixed.prepare_native_sources(graph);
                crate::tuples::scalarize(&mut fixed.ir.0);
                crate::verify_after(&fixed.ir.0, "managed tuple scalarization")?;
                crate::digit_sums::specialize(&mut fixed.ir.0);
                crate::verify_after(&fixed.ir.0, "managed digit reduction fusion")?;
                forward_text_writes(&mut fixed.ir.0);
                crate::verify_after(&fixed.ir.0, "managed text write forwarding")?;
                crate::list_bounds::specialize(&mut fixed.ir.0);
                crate::verify_after(&fixed.ir.0, "managed list bounds specialization")?;
                crate::range_specialization::specialize(&mut fixed.ir.0);
                crate::verify_after(&fixed.ir.0, "managed range specialization")?;
                crate::reductions::specialize(&mut fixed.ir.0);
                crate::verify_after(&fixed.ir.0, "managed reduction specialization")?;
                image = Some(emit(graph, fixed, name)?);
            }
            Ok(program)
        },
    )?;
    image.ok_or_else(|| "a fixed checked graph is required".into())
}

fn emit(
    graph: &crate::modules::SourceGraph,
    fixed: &crate::FixedProgram,
    name: &str,
) -> Result<Vec<u8>> {
    let (module, owners) = &fixed.ir;
    let mut asm = Assembly::default();
    let owner = asm.main_module();
    let support = asm.alloc_string("Imre.Managed");
    let runtime_name = asm.alloc_string("Imre.Managed.Runtime");
    let runtime = asm.alloc_class_ref(ClassRef::new(runtime_name, Some(support), false, [].into()));
    let py_int_name = asm.alloc_string("Imre.Managed.PyInt");
    let py_int = asm.alloc_class_ref(ClassRef::new(py_int_name, Some(support), true, [].into()));
    let py_int_list_name = asm.alloc_string("Imre.Managed.PyIntList");
    let py_int_list = asm.alloc_class_ref(ClassRef::new(
        py_int_list_name,
        Some(support),
        false,
        [].into(),
    ));
    let record_classes = emit_record_classes(&mut asm, module, support, runtime, py_int, py_int_list)?;
    let globals: Vec<_> = (0..module.globals.len())
        .map(|i| asm.add_static(OBJ, format!("_global_{i}"), false, owner, None, false))
        .collect();
    let mut statics = StaticValues::default();
    let all_functions: Vec<&ir::Function> =
        module.functions.iter().chain([&module.entry]).collect();
    let function_ranges: Vec<_> = all_functions
        .iter()
        .map(|&f| crate::ranges::analyze_functions(std::iter::once(f)))
        .collect();
    let all_local_types: Vec<_> = all_functions
        .iter()
        .zip(&function_ranges)
        .map(|(&f, ranges)| managed_local_types(f, ranges, py_int, py_int_list, &record_classes))
        .collect();
    let mut called_internally = vec![false; module.functions.len()];
    for &f in &all_functions {
        crate::ir::walk_expressions(&f.body, &mut |expr| match &expr.without_location().kind {
            E::Call(index, _) | E::Construct { initializer: index, .. } => {
                if let Some(flag) = called_internally.get_mut(*index) {
                    *flag = true;
                }
            }
            _ => {}
        });
    }
    let can_fail = analyze_can_fail(module, &all_functions, &function_ranges, &all_local_types);
    let mut declarations = Vec::new();
    let mut refs = Vec::new();
    let mut method_params = Vec::new();
    let mut method_returns = Vec::new();
    let mut method_returns_none = Vec::new();
    for (i, &f) in all_functions.iter().enumerate() {
        let local_types = &all_local_types[i];
        let def = fixed.declaration_ranges.get(i).and_then(|range| {
            let source = &graph.modules[owners[i]];
            source.parsed.suite().iter().find_map(|s| match s {
                Stmt::FunctionDef(d) if d.range() == *range => Some(d),
                _ => None,
            })
        });
        let (name, params, access) = if i == module.functions.len() {
            ("__module_entry".to_owned(), vec![], Access::Public)
        } else if let Some(d) = def.filter(|_| owners[i] == graph.entry) {
            let n = d.name.to_string();
            if matches!(n.as_str(), "entrypoint" | "__module_entry") || n.starts_with("__imre_") {
                return Err(format!("reserved export name {n}"));
            }
            let params = d
                .parameters
                .posonlyargs
                .iter()
                .chain(&d.parameters.args)
                .map(|p| Some(asm.alloc_string(p.name().to_string())))
                .collect::<Vec<_>>();
            if params.len() != f.params.len() {
                return Err(format!("unsupported public signature {n}"));
            }
            (n, params, Access::Public)
        } else {
            (
                format!("__imre_{i}"),
                vec![None; f.params.len()],
                Access::Private,
            )
        };
        let typed_params = f
            .params
            .iter()
            .map(|&slot| local_types[slot])
            .collect::<Vec<_>>();
        let returns_none = f.returns == ir::Type::None;
        let is_entry = i == module.functions.len();
        let internal_ret = if is_entry || can_fail[i] {
            OBJ
        } else {
            match f.returns {
                ir::Type::None => Type::Void,
                ir::Type::Bool => Type::Bool,
                ir::Type::ListInt => Type::ClassRef(py_int_list),
                ir::Type::Class(c) => record_classes
                    .get(c)
                    .and_then(Option::as_ref)
                    .map_or(OBJ, |rec| Type::ClassRef(rec.class_ref)),
                ir::Type::Int => {
                    if returns_all_small(f, &function_ranges[i]) {
                        I64
                    } else {
                        Type::ClassRef(py_int)
                    }
                }
                _ => OBJ,
            }
        };
        let split_public = !is_entry
            && access == Access::Public
            && called_internally[i]
            && (typed_params.iter().any(|&ty| ty != OBJ) || internal_ret != OBJ);
        let (impl_name, impl_params, impl_access, parameter_types, ret_type, public_wrapper) =
            if split_public {
                (
                    format!("__imre_impl_{i}"),
                    vec![None; f.params.len()],
                    Access::Private,
                    typed_params,
                    internal_ret,
                    Some((name.clone(), params)),
                )
            } else if access == Access::Private {
                (name.clone(), params, Access::Private, typed_params, internal_ret, None)
            } else {
                (
                    name.clone(),
                    params,
                    Access::Public,
                    vec![OBJ; f.params.len()],
                    OBJ,
                    None,
                )
            };
        refs.push(asm.static_mref(&impl_name, parameter_types.clone(), ret_type));
        method_params.push(parameter_types);
        method_returns.push(ret_type);
        method_returns_none.push(returns_none);
        declarations.push((impl_params, impl_access, name, public_wrapper));
    }
    for (i, ((((params, access, name, public_wrapper), &f), ranges), local_types)) in
        declarations
            .into_iter()
            .zip(&all_functions)
            .zip(function_ranges)
            .zip(all_local_types)
            .enumerate()
    {
        let body = Body::new(
            &mut asm,
            module,
            runtime,
            py_int,
            py_int_list,
            &record_classes,
            &refs,
            &method_params,
            &method_returns,
            &can_fail,
            &method_returns_none,
            &globals,
            &mut statics,
            ranges,
            local_types,
            method_returns[i],
            can_fail[i],
            method_returns_none[i],
            function_has_try(f),
        )
        .finish(f, access == Access::Public)
        .map_err(|e| format!("{name}: {e}"))?;
        let reference = &asm[refs[i]];
        asm.new_method(MethodDef::new(
            access,
            owner,
            reference.name(),
            reference.sig(),
            MethodKind::Static,
            body,
            params,
        ));
        if let Some((public_name, public_params)) = public_wrapper {
            emit_public_wrapper(
                &mut asm,
                owner,
                runtime,
                py_int,
                py_int_list,
                &public_name,
                public_params,
                refs[i],
                &method_params[i],
                method_returns[i],
            );
        }
    }
    let setup_sig = asm.sig([], Type::Void);
    let setup = asm.new_methodref(runtime, "StartProgram", setup_sig, MethodKind::Static, []);
    let int32 = Type::Int(cilly::Int::I32);
    let finish_sig = asm.sig([OBJ], int32);
    let finish = asm.new_methodref(runtime, "FinishProgram", finish_sig, MethodKind::Static, []);
    let setup = asm.alloc_root(CILRoot::call(setup, []));
    let entry = asm.alloc_node(CILNode::call(refs[module.functions.len()], []));
    let status = asm.alloc_node(CILNode::call(finish, [entry]));
    let ret = asm.alloc_root(CILRoot::Ret(status));
    let main_sig = asm.sig([], int32);
    let main = MethodDef::from_blocks(
        Access::Private,
        owner,
        "entrypoint",
        main_sig,
        MethodKind::Static,
        vec![BasicBlock::new(vec![setup, ret], 0, None)],
        vec![],
        vec![],
        &mut asm,
    );
    asm.new_method(main);

    let options = ExportOptions {
        runtime: DotnetRuntime::Net11,
        is_dll: false,
        assembly_name: name.into(),
        module_name: format!("{name}.dll"),
        public_module_full_name: Some("PythonModule".into()),
        pdb_file_name: String::new(),
    };
    asm.opt(&mut asm.default_fuel());
    let (image, _) = asm
        .verify_for_export()
        .map_err(|e| e.to_string())?
        .try_render_pe(&options)
        .map_err(|e| e.to_string())?;
    Ok(image)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ValueKind {
    /// Immutable constant with no side effects.
    Pure,
    /// Direct read of a local variable slot.
    Local(Slot),
    /// Materialized temporary slot that cannot be mutated by later expressions.
    Temp(Slot),
    /// Unmaterialized expression node that has not been spilled to a local.
    Deferred,
}

#[derive(Clone, Copy)]
struct Value {
    node: Node,
    ty: Type,
    kind: ValueKind,
}

impl Value {
    fn pure(node: Node, ty: Type) -> Self {
        Self {
            node,
            ty,
            kind: ValueKind::Pure,
        }
    }
    fn local(node: Node, ty: Type, slot: Slot) -> Self {
        Self {
            node,
            ty,
            kind: ValueKind::Local(slot),
        }
    }
    fn temp(node: Node, ty: Type, slot: Slot) -> Self {
        Self {
            node,
            ty,
            kind: ValueKind::Temp(slot),
        }
    }
    fn deferred(node: Node, ty: Type) -> Self {
        Self {
            node,
            ty,
            kind: ValueKind::Deferred,
        }
    }
}

#[derive(Clone, Copy)]
struct Flow {
    fail: u32,
    ret: u32,
    loop_targets: Option<(u32, u32, u32)>,
    caught: Option<Slot>,
}
#[derive(Default)]
struct StaticValues {
    integers: HashMap<String, Interned<StaticFieldDesc>>,
    bytes: HashMap<Vec<u8>, Interned<StaticFieldDesc>>,
    layouts: HashMap<usize, Interned<StaticFieldDesc>>,
}

struct RecordClassInfo {
    class_ref: Interned<ClassRef>,
    ctor_ref: Interned<MethodRef>,
    fields: Vec<Interned<FieldDesc>>,
    field_types: Vec<Type>,
}

fn emit_record_classes(
    asm: &mut Assembly,
    module: &ir::Module,
    support: Interned<cilly::IString>,
    runtime: Interned<ClassRef>,
    py_int: Interned<ClassRef>,
    py_int_list: Interned<ClassRef>,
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
    // Instance..ctor(string) is called with `call` (`MethodKind::Instance`); `OBJ` as the
    // implicit receiver slot satisfies cilly's typechecker for any subclass `this`, while PE
    // export strips `inputs()[0]` for `HASTHIS` signatures.
    let base_ctor_sig = asm.sig([OBJ, Type::PlatformString], Type::Void);
    let base_ctor_ref =
        asm.new_methodref(instance_cref, ".ctor", base_ctor_sig, MethodKind::Instance, []);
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
    let py_int_ty = Type::ClassRef(py_int);
    let box_int_sig = asm.sig([py_int_ty], OBJ);
    let box_int_ref = asm.new_methodref(py_int, "Box", box_int_sig, MethodKind::Static, []);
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
                ir::Type::ListInt => Type::ClassRef(py_int_list),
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
        let qualified = asm.alloc_string(module.class_metadata[c].qualified_name.clone());
        let name_node = asm.alloc_node(Const::PlatformString(qualified));
        let call_base = asm.alloc_root(CILRoot::call(base_ctor_ref, [this, name_node]));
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

fn managed_local_types(
    f: &ir::Function,
    ranges: &crate::ranges::RangeFacts<'_>,
    py_int: Interned<ClassRef>,
    py_int_list: Interned<ClassRef>,
    record_classes: &[Option<RecordClassInfo>],
) -> Vec<Type> {
    f.locals
        .iter()
        .zip(ranges.small_locals(f))
        .map(|(&ty, small)| match ty {
            ir::Type::Int if small => I64,
            ir::Type::Int => Type::ClassRef(py_int),
            ir::Type::Bool => Type::Bool,
            ir::Type::ListInt => Type::ClassRef(py_int_list),
            ir::Type::Class(c) => record_classes
                .get(c)
                .and_then(Option::as_ref)
                .map_or(OBJ, |rec| Type::ClassRef(rec.class_ref)),
            _ => OBJ,
        })
        .collect()
}

struct Body<'a> {
    asm: &'a mut Assembly,
    module: &'a ir::Module,
    runtime: Interned<ClassRef>,
    methods: &'a [Interned<MethodRef>],
    method_params: &'a [Vec<Type>],
    method_returns: &'a [Type],
    method_can_fail: &'a [bool],
    method_returns_none: &'a [bool],
    globals: &'a [Interned<StaticFieldDesc>],
    statics: &'a mut StaticValues,
    py_int: Interned<ClassRef>,
    py_int_list: Interned<ClassRef>,
    record_classes: &'a [Option<RecordClassInfo>],
    ranges: crate::ranges::RangeFacts<'a>,
    locals: Vec<Type>,
    ret_type: Type,
    can_fail: bool,
    result: Option<Slot>,
    error: Option<Slot>,
    invalid_fail_edge: bool,
    blocks: Vec<Vec<Root>>,
    current: Option<u32>,
}
impl<'a> Body<'a> {
    #[allow(clippy::too_many_arguments)]
    fn new(
        asm: &'a mut Assembly,
        module: &'a ir::Module,
        runtime: Interned<ClassRef>,
        py_int: Interned<ClassRef>,
        py_int_list: Interned<ClassRef>,
        record_classes: &'a [Option<RecordClassInfo>],
        methods: &'a [Interned<MethodRef>],
        method_params: &'a [Vec<Type>],
        method_returns: &'a [Type],
        method_can_fail: &'a [bool],
        method_returns_none: &'a [bool],
        globals: &'a [Interned<StaticFieldDesc>],
        statics: &'a mut StaticValues,
        ranges: crate::ranges::RangeFacts<'a>,
        mut locals: Vec<Type>,
        ret_type: Type,
        can_fail: bool,
        returns_none: bool,
        has_try: bool,
    ) -> Self {
        let result = if ret_type == Type::Void || returns_none {
            None
        } else {
            let s = locals.len() as u32;
            locals.push(ret_type);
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
            globals,
            statics,
            py_int,
            py_int_list,
            record_classes,
            ranges,
            locals,
            ret_type,
            can_fail,
            result,
            error,
            invalid_fail_edge: false,
            blocks: vec![vec![]],
            current: Some(0),
        }
    }
    fn finish(mut self, f: &ir::Function, public: bool) -> Result<MethodImpl> {
        let fail = if self.can_fail {
            self.block()
        } else {
            ROOT_FAIL_UNREACHABLE
        };
        let ret = self.block();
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
        self.current = Some(flow.ret);
        let ret_root = if self.ret_type == Type::Void {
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
    fn slot(&mut self, ty: Type) -> Slot {
        let s = self.locals.len() as u32;
        self.locals.push(ty);
        s
    }
    fn py_int_type(&self) -> Type {
        Type::ClassRef(self.py_int)
    }
    fn py_int_list_type(&self) -> Type {
        Type::ClassRef(self.py_int_list)
    }
    fn local_type(&self, slot: Slot) -> Type {
        self.locals[slot as usize]
    }
    fn value_type(&self, ty: ir::Type) -> Type {
        match ty {
            ir::Type::Int => self.py_int_type(),
            ir::Type::Bool => Type::Bool,
            ir::Type::ListInt => self.py_int_list_type(),
            ir::Type::Class(c) => self
                .record_classes
                .get(c)
                .and_then(Option::as_ref)
                .map_or(OBJ, |rec| Type::ClassRef(rec.class_ref)),
            _ => OBJ,
        }
    }
    fn from_object_py_int(&mut self, value: Node) -> Node {
        let py_int = self.py_int_type();
        let sig = self.asm.sig([OBJ], py_int);
        let method = self
            .asm
            .new_methodref(self.py_int, "FromObject", sig, MethodKind::Static, []);
        self.asm.alloc_node(CILNode::call(method, [value]))
    }
    fn from_object_py_int_list(&mut self, value: Node) -> Node {
        let py_int_list = self.py_int_list_type();
        let sig = self.asm.sig([OBJ], py_int_list);
        let method = self.asm.new_methodref(
            self.py_int_list,
            "FromObject",
            sig,
            MethodKind::Static,
            [],
        );
        self.asm.alloc_node(CILNode::call(method, [value]))
    }
    fn convert(&mut self, value: Node, from: Type, to: Type) -> Node {
        if from == to {
            return value;
        }
        let py_int = self.py_int_type();
        let py_int_list = self.py_int_list_type();
        match (from, to) {
            (Type::PlatformString, OBJ) => value,
            (Type::ClassRef(cref), OBJ) if !self.asm[cref].is_valuetype() => value,
            (OBJ, to) if to == py_int_list => self.from_object_py_int_list(value),
            (OBJ, Type::ClassRef(cref)) if !self.asm[cref].is_valuetype() => {
                self.asm.checked_cast(value, cref)
            }
            (Type::Bool, OBJ) => self.raw("Boolean", &[Type::Bool], OBJ, vec![value]),
            (OBJ, Type::Bool) => self.asm.unbox_any(value, Type::Bool),
            (I64, OBJ) => {
                let sig = self.asm.sig([I64], OBJ);
                let method =
                    self.asm
                        .new_methodref(self.py_int, "Box", sig, MethodKind::Static, []);
                self.asm.alloc_node(CILNode::call(method, [value]))
            }
            (from, OBJ) if from == py_int => {
                let sig = self.asm.sig([py_int], OBJ);
                let method =
                    self.asm
                        .new_methodref(self.py_int, "Box", sig, MethodKind::Static, []);
                self.asm.alloc_node(CILNode::call(method, [value]))
            }
            (OBJ, to) if to == py_int => {
                let sig = self.asm.sig([OBJ], py_int);
                let method = self.asm.new_methodref(
                    self.py_int,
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
                    self.py_int,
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
                    self.py_int,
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
    fn load_as(&mut self, slot: Slot, ty: Type) -> Node {
        let value = self.asm.ld_loc(slot);
        self.convert(value, self.local_type(slot), ty)
    }
    fn value_as(&mut self, value: Value, ty: Type) -> Node {
        self.convert(value.node, value.ty, ty)
    }
    fn local_value(&mut self, slot: Slot) -> Value {
        let node = self.asm.ld_loc(slot);
        Value::local(node, self.local_type(slot), slot)
    }
    fn temp_value(&mut self, slot: Slot) -> Value {
        let node = self.asm.ld_loc(slot);
        Value::temp(node, self.local_type(slot), slot)
    }
    fn materialize(&mut self, value: Value) -> Value {
        match value.kind {
            ValueKind::Pure | ValueKind::Temp(_) => value,
            ValueKind::Local(_) | ValueKind::Deferred => {
                let ty = if value.ty == Type::PlatformString {
                    OBJ
                } else {
                    value.ty
                };
                let node = self.convert(value.node, value.ty, ty);
                let slot = self.save_as(node, ty);
                self.temp_value(slot)
            }
        }
    }
    fn store_value(&mut self, dst: Slot, value: Value) {
        if value.kind == ValueKind::Local(dst) {
            return;
        }
        let node = self.value_as(value, self.local_type(dst));
        self.store(dst, node);
    }
    fn discard(&mut self, value: Value) {
        if value.kind == ValueKind::Deferred {
            let pop = self.asm.alloc_root(CILRoot::Pop(value.node));
            self.push(pop);
        }
    }
    fn block(&mut self) -> u32 {
        let id = self.blocks.len() as u32;
        self.blocks.push(vec![]);
        id
    }
    fn push(&mut self, r: Root) {
        self.blocks[self.current.expect("open block") as usize].push(r)
    }
    fn store(&mut self, s: Slot, n: Node) {
        let r = self.asm.st_loc(s, n);
        self.push(r)
    }
    fn save_as(&mut self, n: Node, ty: Type) -> Slot {
        let s = self.slot(ty);
        self.store(s, n);
        s
    }
    fn save(&mut self, n: Node) -> Slot {
        self.save_as(n, OBJ)
    }
    fn copy(&mut self, dst: Slot, src: Slot) {
        let n = self.load_as(src, self.local_type(dst));
        self.store(dst, n)
    }
    fn jump(&mut self, b: u32) {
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
    fn branch(&mut self, cond: Node, yes: u32, no: u32) {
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
    fn fail_with(&mut self, node: Node, flow: Flow) {
        if flow.fail == ROOT_FAIL_UNREACHABLE {
            self.invalid_fail_edge = true;
            self.current = None;
            return;
        }
        let error = self.error.expect("error slot");
        self.store(error, node);
        self.jump(flow.fail);
    }
    fn fail_from(&mut self, slot: Slot, flow: Flow) {
        if flow.fail == ROOT_FAIL_UNREACHABLE {
            self.invalid_fail_edge = true;
            self.current = None;
            return;
        }
        let error = self.error.expect("error slot");
        self.copy(error, slot);
        self.jump(flow.fail);
    }
    fn raw(&mut self, name: &str, types: &[Type], out: Type, args: Vec<Node>) -> Node {
        let sig = self.asm.sig(types, out);
        let r = self
            .asm
            .new_methodref(self.runtime, name, sig, MethodKind::Static, []);
        self.asm.alloc_node(CILNode::call(r, args))
    }
    fn call_void(&mut self, name: &str, types: &[Type], args: Vec<Node>) {
        let sig = self.asm.sig(types, Type::Void);
        let r = self
            .asm
            .new_methodref(self.runtime, name, sig, MethodKind::Static, []);
        let call = self.asm.alloc_root(CILRoot::call(r, args));
        self.push(call);
    }
    fn text(&mut self, s: &str) -> Node {
        let n = self.asm.ldstr(s);
        self.asm.alloc_node(n)
    }
    fn string_value(&mut self, s: &str) -> Value {
        let node = self.text(s);
        Value::pure(node, Type::PlatformString)
    }
    fn none(&mut self) -> Node {
        let object = ClassRef::object(self.asm);
        self.asm.alloc_node(Const::Null(object))
    }
    fn nodes(&mut self, args: &[Slot]) -> Vec<Node> {
        args.iter().map(|&s| self.load_as(s, OBJ)).collect()
    }
    fn value_nodes(&mut self, args: &[Value]) -> Vec<Node> {
        args.iter().map(|&v| self.value_as(v, OBJ)).collect()
    }
    fn primitive(&mut self, name: &str, args: &[Slot], out: Type) -> Node {
        let nodes = self.nodes(args);
        self.raw(name, &vec![OBJ; args.len()], out, nodes)
    }
    fn primitive_values(&mut self, name: &str, args: &[Value], out: Type) -> Node {
        let nodes = self.value_nodes(args);
        self.raw(name, &vec![OBJ; args.len()], out, nodes)
    }
    fn checked(&mut self, n: Node, flow: Flow) -> Value {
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
    fn checked_null_ok(&mut self, n: Node, flow: Flow) {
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
    fn op(&mut self, name: &str, args: &[Value], flow: Flow) -> Value {
        let n = self.primitive_values(name, args, OBJ);
        self.checked(n, flow)
    }
    /// Emit a helper whose return type carries a Python value only.
    fn value_op(&mut self, name: &str, args: &[Value]) -> Value {
        let n = self.primitive_values(name, args, OBJ);
        Value::deferred(n, OBJ)
    }
    fn integer(&mut self, value: &str) -> Value {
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
            let method = self
                .asm
                .new_methodref(self.py_int, "Parse", sig, MethodKind::Static, []);
            let integer = self.asm.alloc_node(CILNode::call(method, [text]));
            let init = self.asm.set_static_field(field, integer);
            self.asm.add_cctor(&[init]);
            self.statics.integers.insert(value.to_owned(), field);
            field
        };
        let node = self.asm.alloc_node(CILNode::LdStaticField(field));
        Value::pure(node, ty)
    }
    fn bytes_literal(&mut self, data: &[u8]) -> Value {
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
            let bytes = self.raw(
                "BytesFromBase64",
                &[Type::PlatformString],
                OBJ,
                vec![text],
            );
            let init = self.asm.set_static_field(field, bytes);
            self.asm.add_cctor(&[init]);
            self.statics.bytes.insert(data.to_vec(), field);
            field
        };
        let node = self.asm.alloc_node(CILNode::LdStaticField(field));
        Value::pure(node, OBJ)
    }
    fn dict_literal(&mut self, entries: &[ir::DictEntry], flow: Flow) -> Result<Value> {
        let n = self.raw("NewDict", &[], OBJ, vec![]);
        let dict = self.save(n);
        let dict_val = self.temp_value(dict);
        for entry in entries {
            if let Some(key) = &entry.key {
                let [k, v] = self.eval_pair(key, &entry.value, flow)?;
                let args = self.value_nodes(&[dict_val, k, v]);
                self.call_void("DictSetVoid", &[OBJ, OBJ, OBJ], args);
            } else {
                let mapping = self.eval(&entry.value, flow)?;
                let update = self.primitive_values("DictUpdate", &[dict_val, mapping], OBJ);
                let pop = self.asm.alloc_root(CILRoot::Pop(update));
                self.push(pop);
            }
        }
        Ok(dict_val)
    }
    fn set_literal(&mut self, values: &[Expr], flow: Flow) -> Result<Value> {
        let n = self.raw("NewSet", &[], OBJ, vec![]);
        let set = self.save(n);
        let set_val = self.temp_value(set);
        for item in values {
            if let Some(spread) = item.spread_operand() {
                let source = self.eval(spread, flow)?;
                let update = self.primitive_values("SetUpdate", &[set_val, source], OBJ);
                let pop = self.asm.alloc_root(CILRoot::Pop(update));
                self.push(pop);
            } else {
                let elem = self.eval(item, flow)?;
                let add = self.primitive_values("SetAdd", &[set_val, elem], OBJ);
                let pop = self.asm.alloc_root(CILRoot::Pop(add));
                self.push(pop);
            }
        }
        Ok(set_val)
    }
    fn instance_check(&mut self, value: Value, kind: ir::InstanceType) -> Result<Node> {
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
    fn py_int_call(&mut self, name: &str, types: &[Type], out: Type, args: Vec<Node>) -> Node {
        let signature = self.asm.sig(types, out);
        let method = self
            .asm
            .new_methodref(self.py_int, name, signature, MethodKind::Static, []);
        self.asm.alloc_node(CILNode::call(method, args))
    }
    fn py_int_list_call(&mut self, name: &str, types: &[Type], out: Type, args: Vec<Node>) -> Node {
        let signature = self.asm.sig(types, out);
        let method =
            self.asm
                .new_methodref(self.py_int_list, name, signature, MethodKind::Static, []);
        self.asm.alloc_node(CILNode::call(method, args))
    }
    fn py_int_list_call_void(&mut self, name: &str, types: &[Type], args: Vec<Node>) {
        let signature = self.asm.sig(types, Type::Void);
        let method =
            self.asm
                .new_methodref(self.py_int_list, name, signature, MethodKind::Static, []);
        let call = self.asm.alloc_root(CILRoot::call(method, args));
        self.push(call);
    }
    fn ensure_reusable_int_list(&mut self, receiver: Value) -> Value {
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
    fn get_int_list(&mut self, receiver: Value, index: Value, small: bool, flow: Flow) -> Value {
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
        let invalid = self.asm.alloc_node(CILNode::BinOp(idx_node, zero, BinOp::Lt));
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
    fn integer_operator(&mut self, name: &str, args: &[Value], result: Type) -> Node {
        let ty = self.py_int_type();
        let args = args
            .iter()
            .map(|&arg| self.value_as(arg, ty))
            .collect::<Vec<_>>();
        self.py_int_call(name, &vec![ty; args.len()], result, args)
    }
    fn integer_arithmetic(&mut self, name: &str, args: &[Value]) -> Value {
        let ty = self.py_int_type();
        let value = self.integer_operator(name, args, ty);
        Value::deferred(value, ty)
    }
    fn integer_checked_op(&mut self, name: &str, args: &[Value], flow: Flow) -> Value {
        let ty = self.py_int_type();
        let nodes = args
            .iter()
            .map(|&arg| self.value_as(arg, ty))
            .collect::<Vec<_>>();
        let n = self.raw(name, &vec![ty; nodes.len()], OBJ, nodes);
        self.checked(n, flow)
    }
    fn get(&mut self, receiver: Value, index: Value, flow: Flow) -> Value {
        if receiver.ty == self.py_int_list_type() {
            return self.get_int_list(receiver, index, false, flow);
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
    fn invert_bool(&mut self, value: Node) -> Node {
        let false_const = self.asm.alloc_node(Const::Bool(false));
        self.asm
            .alloc_node(CILNode::BinOp(value, false_const, BinOp::Eq))
    }
    fn integer_condition(&mut self, op: ast::CmpOp, name: &str, args: &[Value]) -> (Node, bool) {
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
    fn truth_value(&mut self, value: Value) -> Node {
        match value.ty {
            Type::Bool => value.node,
            I64 => {
                let zero = self.asm.alloc_node(Const::I64(0));
                let is_zero = self.asm.alloc_node(CILNode::BinOp(value.node, zero, BinOp::Eq));
                self.invert_bool(is_zero)
            }
            ty if ty == self.py_int_type() => {
                let sig = self.asm.sig([ty], Type::Bool);
                let method =
                    self.asm
                        .new_methodref(self.py_int, "ToBool", sig, MethodKind::Static, []);
                self.asm.alloc_node(CILNode::call(method, [value.node]))
            }
            ty if ty == self.py_int_list_type() => {
                self.py_int_list_call("ToBool", &[ty], Type::Bool, vec![value.node])
            }
            _ => self.primitive_values("Truth", &[value], Type::Bool),
        }
    }
    fn is_none_value(&mut self, value: Value) -> Node {
        if value.ty == OBJ {
            let null = self.none();
            self.asm
                .alloc_node(CILNode::BinOp(value.node, null, BinOp::Eq))
        } else {
            self.discard(value);
            self.asm.alloc_node(Const::Bool(false))
        }
    }
    fn compare_condition(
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
    fn test_value(&mut self, value: Value, yes: u32, no: u32) {
        if value.ty == I64 {
            let zero = self.asm.alloc_node(Const::I64(0));
            let is_zero = self.asm.alloc_node(CILNode::BinOp(value.node, zero, BinOp::Eq));
            self.branch(is_zero, no, yes);
        } else {
            let t = self.truth_value(value);
            self.branch(t, yes, no);
        }
    }
    fn test_slot(&mut self, s: Slot, yes: u32, no: u32) {
        let value = self.local_value(s);
        self.test_value(value, yes, no);
    }
    fn branch_expr(&mut self, value: &Expr, flow: Flow, yes: u32, no: u32) -> Result<()> {
        match &value.without_location().kind {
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
                let matched = self.primitive_values("SetContainsValue", &args, Type::Bool);
                self.branch(matched, yes, no);
            }
            E::Builtin(Builtin::DictContains, arg_exprs) if arg_exprs.len() == 2 => {
                let args = self.eval_operands(arg_exprs, flow)?;
                let matched = self.primitive_values("DictContainsValue", &args, Type::Bool);
                self.branch(matched, yes, no);
            }
            _ => {
                let condition = self.eval(value, flow)?;
                self.test_value(condition, yes, no);
            }
        }
        Ok(())
    }
    fn branch_compare_chain(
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
                ValueKind::Deferred => !last || !is_inline_expr(rhs_expr),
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
    fn record_layout(&mut self, class: usize) -> Node {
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
    fn class_field(&mut self, ty: ir::Type, index: usize) -> Result<(Node, Node)> {
        let ir::Type::Class(class) = ty else {
            return Err(format!("field on {ty:?}"));
        };
        let slot = i32::try_from(index).map_err(|_| "record layout is too large")?;
        let slot = self.asm.alloc_node(Const::I32(slot));
        Ok((self.record_layout(class), slot))
    }
    fn call(&mut self, index: usize, values: &[Value], flow: Flow) -> Value {
        let args = values
            .iter()
            .zip(&self.method_params[index])
            .map(|(&value, &ty)| self.value_as(value, ty))
            .collect::<Vec<_>>();
        let ret_ty = self.method_returns[index];
        if !self.method_can_fail[index] {
            if ret_ty == Type::Void {
                let call = self.asm.alloc_root(CILRoot::call(self.methods[index], args));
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
    fn arguments(&mut self, args: &ir::CallArgs, flow: Flow) -> Result<Vec<Value>> {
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
    fn eval_operands(&mut self, values: &[Expr], flow: Flow) -> Result<Vec<Value>> {
        let mut out = Vec::with_capacity(values.len());
        for (i, expr) in values.iter().enumerate() {
            let mut val = self.eval(expr, flow)?;
            let rest = &values[i + 1..];
            let needs_spill = match val.kind {
                ValueKind::Pure | ValueKind::Temp(_) => false,
                ValueKind::Local(_) => rest.iter().any(expr_mutates_local),
                ValueKind::Deferred => rest.iter().any(|next| !is_inline_expr(next)),
            };
            if needs_spill {
                val = self.materialize(val);
            }
            out.push(val);
        }
        Ok(out)
    }
    fn eval_pair(&mut self, a: &Expr, b: &Expr, flow: Flow) -> Result<[Value; 2]> {
        let mut first = self.eval(a, flow)?;
        let needs_spill = match first.kind {
            ValueKind::Pure | ValueKind::Temp(_) => false,
            ValueKind::Local(_) => expr_mutates_local(b),
            ValueKind::Deferred => !is_inline_expr(b),
        };
        if needs_spill {
            first = self.materialize(first);
        }
        let second = self.eval(b, flow)?;
        Ok([first, second])
    }
    fn list(&mut self, args: &[Value]) -> Value {
        let n = self.raw("NewList", &[], OBJ, vec![]);
        let list = self.save(n);
        let list_val = self.temp_value(list);
        for &arg in args {
            let append = self.primitive_values("Append", &[list_val, arg], OBJ);
            let pop = self.asm.alloc_root(CILRoot::Pop(append));
            self.push(pop);
        }
        list_val
    }
    fn int_list(&mut self, args: &[Value]) -> Value {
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
                self.py_int_list_call_void("AppendInt64", &[py_int_list, I64], vec![recv, arg.node]);
            } else {
                let elem = self.value_as(arg, py_int);
                self.py_int_list_call_void(
                    "AppendPyInt",
                    &[py_int_list, py_int],
                    vec![recv, elem],
                );
            }
        }
        list_val
    }
    fn eval(&mut self, v: &Expr, flow: Flow) -> Result<Value> {
        let small = self.ranges.integer(v).is_some();
        self.eval_inner(v.without_location(), flow, small)
            .map_err(|e| {
                if let Some(range) = v.written_range() {
                    format!("{e} at {range:?}")
                } else {
                    e
                }
            })
    }
    #[allow(clippy::too_many_arguments)]
    fn emit_int_divmod(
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
    fn binary_op(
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
    fn eval_inner(&mut self, v: &Expr, flow: Flow, small: bool) -> Result<Value> {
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
            E::Binary(op, a_expr, b_expr) => {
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
                    let result = self.asm.alloc_node(CILNode::BinOp(zero, x.node, BinOp::Sub));
                    return Ok(Value::deferred(result, I64));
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
                if let Some(rec) = self.record_classes.get(c).and_then(Option::as_ref) {
                    let ctor = rec.ctor_ref;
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
                    let object = self.value_as(o, rec_ty);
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
            E::List(xs) | E::Tuple(xs) => {
                let args = self.eval_operands(xs, flow)?;
                self.list(&args)
            }
            E::Dict(entries) => self.dict_literal(entries, flow)?,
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
    fn builtin(
        &mut self,
        b: &Builtin,
        args: &[Expr],
        ty: ir::Type,
        small: bool,
        flow: Flow,
    ) -> Result<Value> {
        let a = self.eval_operands(args, flow)?;
        let py_int = self.py_int_type();
        let py_int_list = self.py_int_list_type();
        Ok(match b {
            Builtin::ActiveException if a.len() == 0 => {
                let caught = flow.caught.ok_or("active exception outside handler")?;
                self.temp_value(caught)
            }
            Builtin::GlobalSet(i) if a.len() == 1 => {
                let n = self.value_as(a[0], OBJ);
                let r = self.asm.set_static_field(self.globals[*i], n);
                self.push(r);
                Value::pure(self.none(), OBJ)
            }
            Builtin::GlobalGet(i) if a.len() == 0 => {
                let n = self
                    .asm
                    .alloc_node(CILNode::LdStaticField(self.globals[*i]));
                Value::deferred(n, OBJ)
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
                        combined = self.asm.alloc_node(CILNode::BinOp(combined, next, BinOp::Or));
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
            Builtin::BytesGet if a.len() == 2 => self.get(a[0], a[1], flow),
            Builtin::StringGet if a.len() == 2 => self.get(a[0], a[1], flow),
            Builtin::TupleGet if a.len() == 2 => self.get(a[0], a[1], flow),
            Builtin::BytesValidateUtf8 if a.len() == 1 => self.op("BytesValidateUtf8", &a, flow),
            Builtin::DictGet if a.len() == 2 => self.op("DictGet", &a, flow),
            Builtin::DictTryGet(_) if a.len() == 2 => self.value_op("DictTryGet", &a),
            Builtin::DictTryGet(_) if a.len() == 3 => self.value_op("DictGetDefault", &a),
            Builtin::DictGetDefault if a.len() == 3 => self.value_op("DictGetDefault", &a),
            Builtin::DictSetDefault if a.len() == 3 => self.value_op("DictSetDefault", &a),
            Builtin::DictPop if a.len() == 2 => self.op("DictPop", &a, flow),
            Builtin::DictPop if a.len() == 3 => self.value_op("DictPopDefault", &a),
            Builtin::DictCopy if a.len() == 1 => self.value_op("DictCopy", &a),
            Builtin::DictContains if a.len() == 2 => {
                let matched = self.primitive_values("DictContainsValue", &a, Type::Bool);
                Value::deferred(matched, Type::Bool)
            }
            Builtin::DictClear if a.len() == 1 => self.value_op("DictClear", &a),
            Builtin::DictUpdate if !a.is_empty() => {
                for &source in &a[1..] {
                    let update = self.primitive_values("DictUpdate", &[a[0], source], OBJ);
                    let pop = self.asm.alloc_root(CILRoot::Pop(update));
                    self.push(pop);
                }
                Value::pure(self.none(), OBJ)
            }
            Builtin::DictIter(items) if a.len() == 1 => {
                self.value_op(if *items { "DictItemsIter" } else { "DictKeysIter" }, &a)
            }
            Builtin::SetAdd if a.len() == 2 => self.value_op("SetAdd", &a),
            Builtin::SetDiscard if a.len() == 2 => self.value_op("SetDiscard", &a),
            Builtin::SetContains if a.len() == 2 => {
                let matched = self.primitive_values("SetContainsValue", &a, Type::Bool);
                Value::deferred(matched, Type::Bool)
            }
            Builtin::SetIter if a.len() == 1 => self.value_op("SetIter", &a),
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
            Builtin::ByteArrayNew if a.is_empty() => self.value_op("ByteArrayNew", &[]),
            Builtin::ByteArrayAppend if a.len() == 2 => self.op("ByteArrayAppend", &a, flow),
            Builtin::ByteArrayExtend if a.len() == 2 => self.op("ByteArrayExtend", &a, flow),
            Builtin::ByteArrayReverse if a.len() == 1 => self.value_op("ByteArrayReverse", &a),
            Builtin::ListExtendBuffer if a.len() == 1 => {
                if ty == ir::Type::ListInt || a[0].ty == py_int_list {
                    self.discard(a[0]);
                    let node = self.py_int_list_call("New", &[], py_int_list, vec![]);
                    Value::deferred(node, py_int_list)
                } else {
                    self.value_op("ListExtendBuffer", &a)
                }
            }
            Builtin::ListExtendSnapshot if a.len() == 2 => {
                if a[0].ty == py_int_list && a[1].ty == py_int_list {
                    self.py_int_list_call_void(
                        "Extend",
                        &[py_int_list, py_int_list],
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
                if a[0].ty == py_int_list || args[0].ty == ir::Type::ListInt {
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
                } else {
                    self.value_op("Append", &a)
                }
            }
            Builtin::Pop if a.len() == 1 => {
                if a[0].ty == py_int_list || args[0].ty == ir::Type::ListInt {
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
                    let invalid = self.asm.alloc_node(CILNode::BinOp(idx_node, zero, BinOp::Lt));
                    let bad = self.block();
                    let ok = self.block();
                    self.branch(invalid, bad, ok);
                    self.current = Some(bad);
                    let err = self.py_int_list_call("PopIndexOutOfRange", &[], OBJ, vec![]);
                    self.fail_with(err, flow);
                    self.current = Some(ok);
                    let idx_ok = self.asm.ld_loc(idx_slot);
                    if small {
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
            Builtin::Str | Builtin::FormatField(_) if a.len() == 1 => {
                if a[0].ty == self.py_int_type() {
                    let sig = self.asm.sig([self.py_int_type()], Type::PlatformString);
                    let method = self.asm.new_methodref(
                        self.py_int,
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
                    let len = i32::try_from(parts.len())
                        .map_err(|_| "format join has too many parts")?;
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
                    let node = self.primitive_values("ConcatArray", &[arr_val], Type::PlatformString);
                    Value::deferred(node, Type::PlatformString)
                }
            },
            Builtin::Slice if a.len() == 4 => {
                let step_const = slice_step_const(&args[3]).filter(|&s| s != 0);
                if a[0].ty == py_int_list || args[0].ty == ir::Type::ListInt {
                    if let Some(step) = step_const {
                        let list = self.value_as(a[0], py_int_list);
                        self.discard(a[3]);
                        let start_none = matches!(args[1].without_location().kind, E::None);
                        let stop_none = matches!(args[2].without_location().kind, E::None);
                        let node = if (start_none || a[1].ty == I64) && (stop_none || a[2].ty == I64)
                        {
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
                        let start_none = matches!(args[1].without_location().kind, E::None);
                        let stop_none = matches!(args[2].without_location().kind, E::None);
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
            Builtin::SysArgv if a.len() == 0 => self.value_op("Argv", &a),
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
            Builtin::TextEnter if a.len() == 1 => self.value_op("Enter", &a),
            Builtin::TextRead if a.len() == 1 => self.op("Read", &a, flow),
            Builtin::TextWrite if a.len() == 2 => self.op("Write", &a, flow),
            Builtin::TextFlush if a.len() == 1 => self.op("Flush", &a, flow),
            Builtin::TextClose if a.len() == 1 => self.op("Close", &a, flow),
            Builtin::Split if a.len() == 1 => self.value_op("Split", &a),
            Builtin::SplitLines if a.len() == 1 => self.value_op("SplitLines", &a),
            Builtin::Len if a.len() == 1 => {
                if a[0].ty == py_int_list {
                    let length =
                        self.py_int_list_call("Length", &[py_int_list], I64, vec![a[0].node]);
                    Value::deferred(length, I64)
                } else {
                    let length = self.primitive_values("LengthValue", &a, I64);
                    Value::deferred(length, I64)
                }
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
                // Fixed IR only uses this operation after establishing the index bounds.
                if a[0].ty == py_int_list || args[0].ty == ir::Type::ListInt {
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
                    self.get_int_list(a[0], a[1], small, flow)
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
    fn clear(&mut self, slots: &[usize]) {
        for &i in slots {
            let ty = self.local_type(i as u32);
            if ty == OBJ {
                let n = self.none();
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
        }
    }
    fn suite(&mut self, ss: &[S], flow: Flow) -> Result<()> {
        for s in ss {
            if self.current.is_none() {
                break;
            }
            self.stmt(s, flow)?;
        }
        Ok(())
    }
    fn emit_set_item(
        &mut self,
        table_ty: ir::Type,
        tbl: Value,
        idx: Value,
        val: Value,
        flow: Flow,
    ) {
        let py_int_list = self.py_int_list_type();
        if tbl.ty == py_int_list || table_ty == ir::Type::ListInt {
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
    fn stmt(&mut self, s: &S, flow: Flow) -> Result<()> {
        match s {
            S::Position(..) => {}
            S::Clear(i) => self.clear(&[*i]),
            S::Move(to, from) => {
                self.copy(*to as u32, *from as u32);
                if to != from {
                    self.clear(&[*from])
                }
            }
            S::Assign(i, x) => {
                let v = self.eval(x, flow)?;
                self.store_value(*i as u32, v);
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
                        ValueKind::Deferred => rest.iter().any(|next| !is_inline_expr(next)),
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
                if matches!(table.ty, ir::Type::Dict(_)) {
                    let args = self.value_nodes(&[tbl, idx, val]);
                    self.call_void("DictSetVoid", &[OBJ, OBJ, OBJ], args);
                } else {
                    self.emit_set_item(table.ty, tbl, idx, val, flow);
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
                if matches!(table.ty, ir::Type::Dict(_))
                    && element_ty == ir::Type::Int
                    && rhs.ty == ir::Type::Int
                    && op == ir::Binary::Add
                    && is_inline_expr(rhs)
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
                let old = if matches!(table.ty, ir::Type::Dict(_)) {
                    self.op("DictGet", &[tbl, k], flow)
                } else if table.ty == ir::Type::ListInt || tbl.ty == self.py_int_list_type() {
                    self.get_int_list(tbl, k, false, flow)
                } else {
                    self.get(tbl, k, flow)
                };
                let old = if is_inline_expr(rhs) {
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
                if matches!(table.ty, ir::Type::Dict(_)) {
                    let args = self.value_nodes(&[tbl, k, updated]);
                    self.call_void("DictSetVoid", &[OBJ, OBJ, OBJ], args);
                } else {
                    self.emit_set_item(table.ty, tbl, k, updated, flow);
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
                    let object = self.value_as(o, rec_ty);
                    let val = self.value_as(v, field_ty);
                    let root = self.asm.set_field(field, object, val);
                    self.push(root);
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
                    let rec_ty = Type::ClassRef(rec.class_ref);
                    let o = self.eval(obj, flow)?;
                    let o = self.materialize(o);
                    let object = self.value_as(o, rec_ty);
                    let old_node = self.asm.ld_field(object, field);
                    let mut old = Value::deferred(old_node, field_clr_ty);
                    if !is_inline_expr(rhs) {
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
                    let object = self.value_as(o, rec_ty);
                    let val = self.value_as(updated, field_clr_ty);
                    let root = self.asm.set_field(field, object, val);
                    self.push(root);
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
                    if !is_inline_expr(rhs) {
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
                let native_i64 = self.ranges.range_cursor(s).is_some()
                    && self.local_type(cursor_slot) == I64
                    && self.local_type(stop_slot) == I64
                    && self.local_type(step_slot) == I64;
                let head = self.block();
                let iteration = self.block();
                let bump = self.block();
                let exhausted = self.block();
                let end = self.block();
                let pos_slot = if native_i64 {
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
                    let cur = self.asm.ld_loc(cursor_slot);
                    let inc = if !explicit_step {
                        self.asm.alloc_node(Const::I64(1))
                    } else {
                        self.asm.ld_loc(step_slot)
                    };
                    let sum = self.asm.alloc_node(CILNode::BinOp(cur, inc, BinOp::Add));
                    self.store(cursor_slot, sum);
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
                let k = self.value_op("IterCurrentKey", &[iter_val]);
                self.store_value(*key as u32, k);
                let v = self.value_op("IterCurrentValue", &[iter_val]);
                self.store_value(*val_slot as u32, v);
                self.jump(done);
                self.current = Some(done);
            }
            S::While(cond, body, otherwise) => {
                let head = self.block();
                let body_id = self.block();
                let other = self.block();
                let end = self.block();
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
                            ValueKind::Deferred => !is_inline_expr(c),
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
    fn write_int_call(&mut self, stream: Value, val: Value, prefix: Option<&str>, lf: bool) -> Node {
        let stream_node = self.value_as(stream, OBJ);
        if let Some(pre) = prefix {
            let pre_node = self.text(pre);
            if val.ty == I64 {
                let name = if lf {
                    "WritePrefixInt64Lf"
                } else {
                    "WritePrefixInt64"
                };
                self.raw(
                    name,
                    &[OBJ, OBJ, I64],
                    OBJ,
                    vec![stream_node, pre_node, val.node],
                )
            } else {
                let py_int = self.py_int_type();
                let int_node = self.value_as(val, py_int);
                let name = if lf {
                    "WritePrefixPyIntLf"
                } else {
                    "WritePrefixPyInt"
                };
                self.raw(
                    name,
                    &[OBJ, OBJ, py_int],
                    OBJ,
                    vec![stream_node, pre_node, int_node],
                )
            }
        } else if val.ty == I64 {
            let name = if lf { "WriteInt64Lf" } else { "WriteInt64" };
            self.raw(name, &[OBJ, I64], OBJ, vec![stream_node, val.node])
        } else if val.ty == self.py_int_type() {
            let py_int = self.py_int_type();
            let name = if lf { "WritePyIntLf" } else { "WritePyInt" };
            self.raw(name, &[OBJ, py_int], OBJ, vec![stream_node, val.node])
        } else if lf {
            let py_int = self.py_int_type();
            let int_node = self.value_as(val, py_int);
            self.raw("WritePyIntLf", &[OBJ, py_int], OBJ, vec![stream_node, int_node])
        } else {
            let obj = self.value_as(val, OBJ);
            self.raw("WriteValue", &[OBJ, OBJ], OBJ, vec![stream_node, obj])
        }
    }
    fn emit_discarded_text_write(
        &mut self,
        stream_expr: &Expr,
        text_expr: &Expr,
        flow: Flow,
    ) -> Result<()> {
        let mut raw = Vec::new();
        collect_write_exprs(text_expr, &mut raw);
        let can_stream = raw.len() == 1 || raw[1..].iter().all(|e| is_inline_expr(e));
        if !can_stream {
            let [stream, text] = self.eval_pair(stream_expr, text_expr, flow)?;
            let status = self.primitive_values("WriteVoid", &[stream, text], OBJ);
            self.checked_null_ok(status, flow);
            return Ok(());
        }
        let mut parts: Vec<WritePart<'_>> = Vec::with_capacity(raw.len());
        for leaf in raw {
            let part = match &leaf.kind {
                E::Str(s) => {
                    if s.is_empty() {
                        continue;
                    }
                    WritePart::Literal(s.clone())
                }
                E::Builtin(Builtin::Str | Builtin::FormatField(_), args)
                    if let [arg] = args.as_slice() =>
                {
                    if arg.ty == ir::Type::Int {
                        WritePart::Int(arg)
                    } else if arg.ty == ir::Type::Str {
                        WritePart::Text(arg)
                    } else {
                        WritePart::Value(arg)
                    }
                }
                _ => WritePart::Text(leaf),
            };
            match (parts.last_mut(), part) {
                (Some(WritePart::Literal(prev)), WritePart::Literal(next)) => {
                    prev.push_str(&next);
                }
                (Some(prev @ WritePart::Literal(_)), WritePart::Text(expr)) => {
                    let prefix = match std::mem::replace(prev, WritePart::Text(expr)) {
                        WritePart::Literal(s) => s,
                        _ => unreachable!(),
                    };
                    *prev = WritePart::PrefixText(prefix, expr);
                }
                (Some(prev @ WritePart::Literal(_)), WritePart::Int(expr)) => {
                    let prefix = match std::mem::replace(prev, WritePart::Int(expr)) {
                        WritePart::Literal(s) => s,
                        _ => unreachable!(),
                    };
                    *prev = WritePart::PrefixInt(prefix, expr);
                }
                (Some(prev @ WritePart::Text(_)), WritePart::Literal(next)) if next == "\n" => {
                    if let WritePart::Text(expr) = *prev {
                        *prev = WritePart::TextLf(expr);
                    }
                }
                (Some(prev @ WritePart::PrefixText(..)), WritePart::Literal(next))
                    if next == "\n" =>
                {
                    let (prefix, expr) = match std::mem::replace(prev, WritePart::Literal(String::new())) {
                        WritePart::PrefixText(s, e) => (s, e),
                        _ => unreachable!(),
                    };
                    *prev = WritePart::PrefixTextLf(prefix, expr);
                }
                (Some(prev @ WritePart::Int(_)), WritePart::Literal(next)) if next == "\n" => {
                    if let WritePart::Int(expr) = *prev {
                        *prev = WritePart::IntLf(expr);
                    }
                }
                (Some(prev @ WritePart::PrefixInt(..)), WritePart::Literal(next))
                    if next == "\n" =>
                {
                    let (prefix, expr) = match std::mem::replace(prev, WritePart::Literal(String::new())) {
                        WritePart::PrefixInt(s, e) => (s, e),
                        _ => unreachable!(),
                    };
                    *prev = WritePart::PrefixIntLf(prefix, expr);
                }
                (_, next) => parts.push(next),
            }
        }
        if parts.is_empty() {
            parts.push(WritePart::Literal(String::new()));
        }
        if let [single] = parts.as_slice() {
            let status = match single {
                WritePart::Literal(s) => {
                    let stream = self.eval(stream_expr, flow)?;
                    let text = self.string_value(s);
                    self.primitive_values("WriteVoid", &[stream, text], OBJ)
                }
                WritePart::Text(expr) => {
                    let [stream, text] = self.eval_pair(stream_expr, expr, flow)?;
                    self.primitive_values("WriteVoid", &[stream, text], OBJ)
                }
                WritePart::TextLf(expr) => {
                    let [stream, text] = self.eval_pair(stream_expr, expr, flow)?;
                    self.primitive_values("WriteTextLf", &[stream, text], OBJ)
                }
                WritePart::PrefixText(prefix, expr) => {
                    let [stream, text] = self.eval_pair(stream_expr, expr, flow)?;
                    let pre = self.string_value(prefix);
                    self.primitive_values("WriteText2", &[stream, pre, text], OBJ)
                }
                WritePart::PrefixTextLf(prefix, expr) => {
                    let [stream, text] = self.eval_pair(stream_expr, expr, flow)?;
                    let pre = self.string_value(prefix);
                    self.primitive_values("WriteText2Lf", &[stream, pre, text], OBJ)
                }
                WritePart::Int(expr) => {
                    let [stream, val] = self.eval_pair(stream_expr, expr, flow)?;
                    self.write_int_call(stream, val, None, false)
                }
                WritePart::IntLf(expr) => {
                    let [stream, val] = self.eval_pair(stream_expr, expr, flow)?;
                    self.write_int_call(stream, val, None, true)
                }
                WritePart::PrefixInt(prefix, expr) => {
                    let [stream, val] = self.eval_pair(stream_expr, expr, flow)?;
                    self.write_int_call(stream, val, Some(prefix), false)
                }
                WritePart::PrefixIntLf(prefix, expr) => {
                    let [stream, val] = self.eval_pair(stream_expr, expr, flow)?;
                    self.write_int_call(stream, val, Some(prefix), true)
                }
                WritePart::Value(expr) => {
                    let [stream, val] = self.eval_pair(stream_expr, expr, flow)?;
                    self.primitive_values("WriteValue", &[stream, val], OBJ)
                }
            };
            self.checked_null_ok(status, flow);
            return Ok(());
        }
        let stream = self.eval(stream_expr, flow)?;
        let stream = self.materialize(stream);
        let status_slot = self.slot(OBJ);
        let bad = self.block();
        let done = self.block();
        for (i, part) in parts.iter().enumerate() {
            let status = match part {
                WritePart::Literal(s) => {
                    let text = self.string_value(s);
                    self.primitive_values("WriteVoid", &[stream, text], OBJ)
                }
                WritePart::Text(expr) => {
                    let val = self.eval(expr, flow)?;
                    self.primitive_values("WriteVoid", &[stream, val], OBJ)
                }
                WritePart::TextLf(expr) => {
                    let val = self.eval(expr, flow)?;
                    self.primitive_values("WriteTextLf", &[stream, val], OBJ)
                }
                WritePart::PrefixText(prefix, expr) => {
                    let pre = self.string_value(prefix);
                    let val = self.eval(expr, flow)?;
                    self.primitive_values("WriteText2", &[stream, pre, val], OBJ)
                }
                WritePart::PrefixTextLf(prefix, expr) => {
                    let pre = self.string_value(prefix);
                    let val = self.eval(expr, flow)?;
                    self.primitive_values("WriteText2Lf", &[stream, pre, val], OBJ)
                }
                WritePart::Int(expr) => {
                    let val = self.eval(expr, flow)?;
                    self.write_int_call(stream, val, None, false)
                }
                WritePart::IntLf(expr) => {
                    let val = self.eval(expr, flow)?;
                    self.write_int_call(stream, val, None, true)
                }
                WritePart::PrefixInt(prefix, expr) => {
                    let val = self.eval(expr, flow)?;
                    self.write_int_call(stream, val, Some(prefix), false)
                }
                WritePart::PrefixIntLf(prefix, expr) => {
                    let val = self.eval(expr, flow)?;
                    self.write_int_call(stream, val, Some(prefix), true)
                }
                WritePart::Value(expr) => {
                    let val = self.eval(expr, flow)?;
                    self.primitive_values("WriteValue", &[stream, val], OBJ)
                }
            };
            self.store(status_slot, status);
            let loaded = self.asm.ld_loc(status_slot);
            let null = self.none();
            let is_null = self.asm.alloc_node(CILNode::BinOp(loaded, null, BinOp::Eq));
            if i + 1 == parts.len() {
                self.branch(is_null, done, bad);
            } else {
                let next = self.block();
                self.branch(is_null, next, bad);
                self.current = Some(next);
            }
        }
        self.current = Some(bad);
        self.fail_from(status_slot, flow);
        self.current = Some(done);
        Ok(())
    }
    fn try_except(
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

fn const_i64(expr: Option<&Expr>) -> Option<i64> {
    let expr = expr?.without_location();
    match &expr.kind {
        E::Int(n) => n.parse::<i64>().ok(),
        E::Unary(ast::UnaryOp::USub, inner) => {
            if let E::Int(n) = &inner.without_location().kind {
                n.parse::<i128>()
                    .ok()
                    .and_then(|v| v.checked_neg())
                    .and_then(|v| i64::try_from(v).ok())
            } else {
                None
            }
        }
        _ => None,
    }
}

fn slice_step_const(expr: &Expr) -> Option<i64> {
    if matches!(expr.without_location().kind, E::None) {
        Some(1)
    } else {
        const_i64(Some(expr))
    }
}

fn expr_mutates_local(expr: &Expr) -> bool {
    match &expr.without_location().kind {
        E::Int(_) | E::Float(_) | E::Bool(_) | E::Str(_) | E::Bytes(_) | E::None | E::Local(_) => {
            false
        }
        E::Bind(..) | E::Scope { .. } => true,
        E::Present(x) | E::Absent(x) | E::Unwrap(x) | E::Unary(_, x) | E::Field(x, _) => {
            expr_mutates_local(x)
        }
        E::Binary(_, a, b) => expr_mutates_local(a) || expr_mutates_local(b),
        E::List(xs)
        | E::Tuple(xs)
        | E::Set { values: xs, .. }
        | E::Compare(xs, _)
        | E::Boolean(_, xs)
        | E::Builtin(_, xs) => xs.iter().any(expr_mutates_local),
        E::BooleanValue(_, left, right, predicate) => {
            predicate.is_some() || expr_mutates_local(left) || expr_mutates_local(right)
        }
        E::Dict(entries) => entries.iter().any(|entry| {
            entry.key.as_ref().is_some_and(expr_mutates_local) || expr_mutates_local(&entry.value)
        }),
        E::Conditional(c, a, b) => {
            expr_mutates_local(c) || expr_mutates_local(a) || expr_mutates_local(b)
        }
        E::Call(_, args) | E::Construct { args, .. } => {
            args.values.iter().any(expr_mutates_local)
        }
        E::Exception { message, .. } => message.as_deref().is_some_and(expr_mutates_local),
        _ => true,
    }
}

/// True only if lowering `expr` emits zero CIL roots, cannot mutate locals or
/// heap state, and cannot produce a Python `Failure`.
fn is_inline_expr(expr: &Expr) -> bool {
    match &expr.without_location().kind {
        E::Int(_) | E::Bool(_) | E::Str(_) | E::Bytes(_) | E::None | E::Local(_) => true,
        E::Present(x) | E::Unwrap(x) => is_inline_expr(x),
        E::Field(obj, _) if !matches!(obj.ty, ir::Type::Tuple(_)) => is_inline_expr(obj),
        E::Unary(ast::UnaryOp::USub | ast::UnaryOp::Not | ast::UnaryOp::Invert | ast::UnaryOp::UAdd, x) => {
            is_inline_expr(x)
        }
        E::Binary(
            ir::Binary::Add
            | ir::Binary::Subtract
            | ir::Binary::BitAnd
            | ir::Binary::BitOr
            | ir::Binary::BitXor,
            a,
            b,
        ) => is_inline_expr(a) && is_inline_expr(b),
        E::Binary(ir::Binary::Multiply, a, b) => {
            a.ty == ir::Type::Int && b.ty == ir::Type::Int && is_inline_expr(a) && is_inline_expr(b)
        }
        E::Compare(args, ops) if ops.len() == 1 => args.iter().all(is_inline_expr),
        E::Builtin(b, args) => {
            args.iter().all(is_inline_expr)
                && (matches!(
                    b,
                    Builtin::ActiveException
                        | Builtin::GlobalGet(_)
                        | Builtin::UnionInject
                        | Builtin::UnionProject
                        | Builtin::ExceptionCause
                        | Builtin::ExceptionSuppressContext
                        | Builtin::Encode
                        | Builtin::Str
                        | Builtin::Bool
                        | Builtin::FormatField(_)
                        | Builtin::SysArgv
                        | Builtin::Text(ir::TextOperation::StartsWith | ir::TextOperation::Strip(_))
                        | Builtin::RStrip
                        | Builtin::StringIter
                        | Builtin::Split
                        | Builtin::SplitLines
                        | Builtin::Len
                        | Builtin::SequenceGetInBounds
                        | Builtin::ListGetBoundedInBounds { .. }
                        | Builtin::IntBounded { .. }
                        | Builtin::TryDigitSums(_)
                        | Builtin::ByteArrayNew
                        | Builtin::DictTryGet(_)
                        | Builtin::DictGetDefault
                        | Builtin::DictContains
                        | Builtin::SetContains
                ) || matches!(b, Builtin::IsInstance(kinds) if kinds.len() <= 1)
                    || (matches!(b, Builtin::FormatJoin) && args.len() <= 4))
        }
        _ => false,
    }
}

enum WritePart<'a> {
    Literal(String),
    Text(&'a Expr),
    TextLf(&'a Expr),
    PrefixText(String, &'a Expr),
    PrefixTextLf(String, &'a Expr),
    Int(&'a Expr),
    IntLf(&'a Expr),
    PrefixInt(String, &'a Expr),
    PrefixIntLf(String, &'a Expr),
    Value(&'a Expr),
}

fn collect_write_exprs<'a>(expr: &'a Expr, out: &mut Vec<&'a Expr>) {
    let inner = expr.without_location();
    match &inner.kind {
        E::Builtin(Builtin::FormatJoin, parts) => {
            for part in parts {
                collect_write_exprs(part, out);
            }
        }
        E::Binary(ir::Binary::Add, left, right)
            if inner.ty == ir::Type::Str
                && left.ty == ir::Type::Str
                && right.ty == ir::Type::Str =>
        {
            collect_write_exprs(left, out);
            collect_write_exprs(right, out);
        }
        _ => out.push(inner),
    }
}

fn encode_base64(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = chunk.get(1).copied().unwrap_or(0) as u32;
        let b2 = chunk.get(2).copied().unwrap_or(0) as u32;
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((triple >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((triple >> 12) & 0x3f) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((triple >> 6) & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(triple & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

fn exception_name(k: u32) -> Result<&'static str> {
    imre_ast::exceptions::Kind::try_from_raw(k)
        .map(|v| v.name())
        .ok_or_else(|| format!("unknown exception category {k}"))
}

fn integer_comparison_method(op: ast::CmpOp) -> Option<&'static str> {
    Some(match op {
        ast::CmpOp::Eq => "Eq",
        ast::CmpOp::NotEq => "Ne",
        ast::CmpOp::Lt => "Lt",
        ast::CmpOp::LtE => "Le",
        ast::CmpOp::Gt => "Gt",
        ast::CmpOp::GtE => "Ge",
        _ => return None,
    })
}

fn ordered_comparison_method(op: ast::CmpOp) -> Option<&'static str> {
    Some(match op {
        ast::CmpOp::Lt => "Lt",
        ast::CmpOp::LtE => "Le",
        ast::CmpOp::Gt => "Gt",
        ast::CmpOp::GtE => "Ge",
        _ => return None,
    })
}

#[allow(clippy::too_many_arguments)]
fn emit_public_wrapper(
    asm: &mut Assembly,
    owner: cilly::class::ClassDefIdx,
    runtime: Interned<ClassRef>,
    py_int: Interned<ClassRef>,
    py_int_list: Interned<ClassRef>,
    public_name: &str,
    param_names: Vec<Option<Interned<cilly::IString>>>,
    impl_ref: Interned<MethodRef>,
    impl_params: &[Type],
    impl_ret: Type,
) {
    let py_int_ty = Type::ClassRef(py_int);
    let py_int_list_ty = Type::ClassRef(py_int_list);
    let mut call_args = Vec::with_capacity(impl_params.len());
    for (i, &target) in impl_params.iter().enumerate() {
        let arg = asm.alloc_node(CILNode::LdArg(i as u32));
        let converted = if target == py_int_ty || target == I64 {
            let from_sig = asm.sig([OBJ], py_int_ty);
            let from_method =
                asm.new_methodref(py_int, "FromObject", from_sig, MethodKind::Static, []);
            let parsed = asm.alloc_node(CILNode::call(from_method, [arg]));
            if target == I64 {
                let to_sig = asm.sig([py_int_ty], I64);
                let to_method =
                    asm.new_methodref(py_int, "ToInt64", to_sig, MethodKind::Static, []);
                asm.alloc_node(CILNode::call(to_method, [parsed]))
            } else {
                parsed
            }
        } else if target == py_int_list_ty {
            let from_sig = asm.sig([OBJ], py_int_list_ty);
            let from_method =
                asm.new_methodref(py_int_list, "FromObject", from_sig, MethodKind::Static, []);
            asm.alloc_node(CILNode::call(from_method, [arg]))
        } else if target == Type::Bool {
            asm.unbox_any(arg, Type::Bool)
        } else if let Type::ClassRef(cref) = target
            && !asm[cref].is_valuetype()
        {
            asm.checked_cast(arg, cref)
        } else {
            arg
        };
        call_args.push(converted);
    }
    let roots = if impl_ret == Type::Void {
        let call = asm.alloc_root(CILRoot::call(impl_ref, call_args));
        let object = ClassRef::object(asm);
        let null = asm.alloc_node(Const::Null(object));
        let ret = asm.alloc_root(CILRoot::Ret(null));
        vec![call, ret]
    } else {
        let call = asm.alloc_node(CILNode::call(impl_ref, call_args));
        let boxed = if impl_ret == OBJ
            || impl_ret == Type::PlatformString
            || matches!(impl_ret, Type::ClassRef(cref) if !asm[cref].is_valuetype())
        {
            call
        } else if impl_ret == Type::Bool {
            let sig = asm.sig([Type::Bool], OBJ);
            let method = asm.new_methodref(runtime, "Boolean", sig, MethodKind::Static, []);
            asm.alloc_node(CILNode::call(method, [call]))
        } else if impl_ret == I64 || impl_ret == py_int_ty {
            let sig = asm.sig([impl_ret], OBJ);
            let method = asm.new_methodref(py_int, "Box", sig, MethodKind::Static, []);
            asm.alloc_node(CILNode::call(method, [call]))
        } else {
            asm.box_value(call, impl_ret)
        };
        vec![asm.alloc_root(CILRoot::Ret(boxed))]
    };
    let public_sig = asm.sig(vec![OBJ; impl_params.len()], OBJ);
    let public_name = asm.alloc_string(public_name);
    asm.new_method(MethodDef::new(
        Access::Public,
        owner,
        public_name,
        public_sig,
        MethodKind::Static,
        MethodImpl::MethodBody {
            blocks: vec![BasicBlock::new(roots, 0, None)],
            locals: vec![],
        },
        param_names,
    ));
}

fn analyze_can_fail(
    module: &ir::Module,
    functions: &[&ir::Function],
    ranges: &[crate::ranges::RangeFacts<'_>],
    local_types: &[Vec<Type>],
) -> Vec<bool> {
    let mut can_fail = vec![false; functions.len()];
    loop {
        let mut changed = false;
        for (i, &f) in functions.iter().enumerate() {
            if !can_fail[i]
                && suite_can_fail(&f.body, module, &ranges[i], &local_types[i], &can_fail)
            {
                can_fail[i] = true;
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    can_fail
}

fn suite_can_fail(
    ss: &[S],
    module: &ir::Module,
    ranges: &crate::ranges::RangeFacts<'_>,
    local_types: &[Type],
    can_fail: &[bool],
) -> bool {
    ss.iter()
        .any(|s| stmt_can_fail(s, module, ranges, local_types, can_fail))
}

fn stmt_can_fail(
    s: &S,
    module: &ir::Module,
    ranges: &crate::ranges::RangeFacts<'_>,
    local_types: &[Type],
    can_fail: &[bool],
) -> bool {
    match s {
        S::Position(..)
        | S::Clear(_)
        | S::Move(_, _)
        | S::Break(_)
        | S::Continue(_)
        | S::Exhaust => false,
        S::Assign(_, x) | S::Return(x) | S::Expr(x) => {
            expr_can_fail(x, module, ranges, local_types, can_fail)
        }
        S::Scope { body, .. } => suite_can_fail(body, module, ranges, local_types, can_fail),
        S::SetItem(_, table, key, value) => {
            !matches!(table.ty, ir::Type::Dict(_))
                || expr_can_fail(table, module, ranges, local_types, can_fail)
                || expr_can_fail(key, module, ranges, local_types, can_fail)
                || expr_can_fail(value, module, ranges, local_types, can_fail)
        }
        S::AugmentItem(..) => true,
        S::SetField(obj, _, value) => {
            expr_can_fail(obj, module, ranges, local_types, can_fail)
                || expr_can_fail(value, module, ranges, local_types, can_fail)
        }
        S::AugmentField(obj, f, op, rhs) => {
            let ir::Type::Class(class) = obj.ty else {
                return true;
            };
            let field_ty = module.class_fields[class][f.slot()];
            expr_can_fail(obj, module, ranges, local_types, can_fail)
                || expr_can_fail(rhs, module, ranges, local_types, can_fail)
                || binary_op_can_fail(*op, field_ty, rhs.ty, Some(rhs), ranges)
        }
        S::If(cond, yes, no) => {
            expr_can_fail(cond, module, ranges, local_types, can_fail)
                || suite_can_fail(yes, module, ranges, local_types, can_fail)
                || suite_can_fail(no, module, ranges, local_types, can_fail)
        }
        S::For {
            cursor,
            stop,
            step,
            args,
            body,
            orelse,
            ..
        } => {
            if args
                .iter()
                .any(|a| expr_can_fail(a, module, ranges, local_types, can_fail))
            {
                return true;
            }
            let explicit_step = args.len() == 3;
            let step_nonzero = if !explicit_step {
                true
            } else if let Some(range) = ranges.integer(&args[2]) {
                range.min > 0 || range.max < 0
            } else {
                const_i64(Some(&args[2])).is_some_and(|v| v != 0)
            };
            let native_i64 = ranges.range_cursor(s).is_some()
                && local_types[*cursor] == I64
                && local_types[*stop] == I64
                && local_types[*step] == I64;
            (!native_i64 && !step_nonzero)
                || suite_can_fail(body, module, ranges, local_types, can_fail)
                || suite_can_fail(orelse, module, ranges, local_types, can_fail)
        }
        S::IterNext { kind, .. } => matches!(kind, ir::IterNextKind::Generic),
        S::While(cond, body, otherwise) => {
            expr_can_fail(cond, module, ranges, local_types, can_fail)
                || suite_can_fail(body, module, ranges, local_types, can_fail)
                || suite_can_fail(otherwise, module, ranges, local_types, can_fail)
        }
        S::Raise(_) => true,
        S::Try {
            body,
            handlers,
            orelse,
            finalbody,
        } => {
            if !finalbody.is_empty() {
                return true;
            }
            let catches_all = handlers
                .iter()
                .any(|h| matches!(h.matcher, ir::ExceptionMatcher::Any));
            (!catches_all && suite_can_fail(body, module, ranges, local_types, can_fail))
                || handlers
                    .iter()
                    .any(|h| suite_can_fail(&h.body, module, ranges, local_types, can_fail))
                || suite_can_fail(orelse, module, ranges, local_types, can_fail)
        }
        _ => true,
    }
}

fn expr_can_fail(
    expr: &Expr,
    module: &ir::Module,
    ranges: &crate::ranges::RangeFacts<'_>,
    local_types: &[Type],
    can_fail: &[bool],
) -> bool {
    match &expr.without_location().kind {
        E::Local(_) | E::Int(_) | E::Str(_) | E::Bytes(_) | E::Bool(_) | E::None => false,
        E::Bind(_, rhs)
        | E::Present(rhs)
        | E::Unwrap(rhs)
        | E::Absent(rhs)
        | E::Unary(_, rhs) => expr_can_fail(rhs, module, ranges, local_types, can_fail),
        E::Binary(op, a, b) => {
            expr_can_fail(a, module, ranges, local_types, can_fail)
                || expr_can_fail(b, module, ranges, local_types, can_fail)
                || binary_op_can_fail(*op, a.ty, b.ty, Some(b), ranges)
        }
        E::Compare(args, _) | E::Boolean(_, args) | E::List(args) | E::Tuple(args) => args
            .iter()
            .any(|a| expr_can_fail(a, module, ranges, local_types, can_fail)),
        E::BooleanValue(_, left, right, predicate) => {
            expr_can_fail(left, module, ranges, local_types, can_fail)
                || expr_can_fail(right, module, ranges, local_types, can_fail)
                || predicate
                    .as_ref()
                    .is_some_and(|p| expr_can_fail(&p.condition, module, ranges, local_types, can_fail))
        }
        E::Conditional(c, a, b) => {
            expr_can_fail(c, module, ranges, local_types, can_fail)
                || expr_can_fail(a, module, ranges, local_types, can_fail)
                || expr_can_fail(b, module, ranges, local_types, can_fail)
        }
        E::Scope { body, value, .. } => {
            suite_can_fail(body, module, ranges, local_types, can_fail)
                || expr_can_fail(value, module, ranges, local_types, can_fail)
        }
        E::Call(index, args) | E::Construct { initializer: index, args } => {
            can_fail.get(*index).copied().unwrap_or(true)
                || args
                    .values
                    .iter()
                    .any(|a| expr_can_fail(a, module, ranges, local_types, can_fail))
        }
        E::Field(obj, _) => {
            matches!(obj.ty, ir::Type::Tuple(_))
                || expr_can_fail(obj, module, ranges, local_types, can_fail)
        }
        E::Dict(entries) => entries.iter().any(|entry| {
            entry
                .key
                .as_ref()
                .is_some_and(|k| expr_can_fail(k, module, ranges, local_types, can_fail))
                || expr_can_fail(&entry.value, module, ranges, local_types, can_fail)
        }),
        E::Set { values, .. } => values.iter().any(|item| {
            let target = item.spread_operand().unwrap_or(item);
            expr_can_fail(target, module, ranges, local_types, can_fail)
        }),
        E::Exception { message, .. } => message
            .as_deref()
            .is_some_and(|m| expr_can_fail(m, module, ranges, local_types, can_fail)),
        E::Builtin(b, args) => {
            builtin_can_fail(b, args)
                || args
                    .iter()
                    .any(|a| expr_can_fail(a, module, ranges, local_types, can_fail))
        }
        _ => true,
    }
}

fn binary_op_can_fail(
    op: ir::Binary,
    a_ty: ir::Type,
    b_ty: ir::Type,
    b_expr: Option<&Expr>,
    ranges: &crate::ranges::RangeFacts<'_>,
) -> bool {
    let integers = a_ty == ir::Type::Int && b_ty == ir::Type::Int;
    match op {
        ir::Binary::Add
        | ir::Binary::Subtract
        | ir::Binary::BitAnd
        | ir::Binary::BitOr
        | ir::Binary::BitXor => false,
        ir::Binary::Multiply => !integers,
        ir::Binary::FloorDivide | ir::Binary::Modulo => {
            if !integers {
                return true;
            }
            let b_nonzero = const_i64(b_expr).is_some_and(|c| c != 0)
                || b_expr
                    .and_then(|e| ranges.integer(e))
                    .is_some_and(|r| r.min > 0 || r.max < 0);
            !b_nonzero
        }
        _ => true,
    }
}

fn builtin_can_fail(b: &Builtin, args: &[Expr]) -> bool {
    match b {
        Builtin::ActiveException
        | Builtin::GlobalSet(_)
        | Builtin::GlobalGet(_)
        | Builtin::IsInstance(_)
        | Builtin::UnionInject
        | Builtin::UnionProject
        | Builtin::DictTryGet(_)
        | Builtin::DictGetDefault
        | Builtin::DictSetDefault
        | Builtin::DictCopy
        | Builtin::DictContains
        | Builtin::DictClear
        | Builtin::DictUpdate
        | Builtin::DictIter(_)
        | Builtin::SetAdd
        | Builtin::SetDiscard
        | Builtin::SetContains
        | Builtin::SetIter
        | Builtin::KeySet
        | Builtin::KeyUnion
        | Builtin::KeyIntersection
        | Builtin::KeyDifference
        | Builtin::BeginListAppends(_)
        | Builtin::FinishListAppends(_)
        | Builtin::RStrip
        | Builtin::ByteArrayNew
        | Builtin::ByteArrayReverse
        | Builtin::ListExtendBuffer
        | Builtin::ListExtendSnapshot
        | Builtin::ListExtendUnhinted
        | Builtin::ExceptionCause
        | Builtin::ExceptionSuppressContext
        | Builtin::Encode
        | Builtin::Append
        | Builtin::Str
        | Builtin::FormatField(_)
        | Builtin::Bool
        | Builtin::IsNone
        | Builtin::FormatJoin
        | Builtin::SysArgv
        | Builtin::Print
        | Builtin::Text(ir::TextOperation::StartsWith | ir::TextOperation::Strip(_))
        | Builtin::StringIter
        | Builtin::TextEnter
        | Builtin::Split
        | Builtin::SplitLines
        | Builtin::Len
        | Builtin::SequenceGetInBounds
        | Builtin::ListGetBoundedInBounds { .. }
        | Builtin::IntBounded { .. }
        | Builtin::TryDigitSums(_) => false,
        Builtin::Slice | Builtin::ListSliceSum if args.len() == 4 => {
            slice_step_const(&args[3]).is_none_or(|s| s == 0)
        }
        Builtin::DictPop => args.len() != 3,
        _ => true,
    }
}

fn returns_all_small(f: &ir::Function, ranges: &crate::ranges::RangeFacts<'_>) -> bool {
    let mut found_return = false;
    let mut all_small = true;
    crate::ir::walk_statements(&f.body, &mut |stmt| {
        if let S::Return(expr) = stmt {
            found_return = true;
            if ranges.integer(expr).is_none() {
                all_small = false;
            }
        }
    });
    found_return && all_small
}

fn function_has_try(f: &ir::Function) -> bool {
    let mut found = false;
    crate::ir::walk_statements(&f.body, &mut |stmt| {
        if matches!(stmt, S::Try { .. }) {
            found = true;
        }
    });
    found
}

struct TextWriteWrapper {
    file_parameter: usize,
    suffix: Option<String>,
}

/// Forward discarded calls to thin `TextIO.write` wrappers (supporting both `+`
/// and f-string `FormatJoin`) directly into `Builtin::TextWrite` so streaming
/// write lowering can format fragments without intermediate string allocations.
fn forward_text_writes(module: &mut ir::Module) {
    let wrappers: Vec<_> = module
        .functions
        .iter()
        .enumerate()
        .map(|(id, function)| {
            if module.source_frames.get(id).is_some_and(Option::is_some) {
                None
            } else {
                match_text_write_wrapper(function)
            }
        })
        .collect();
    if !wrappers.iter().any(Option::is_some) {
        return;
    }
    for function in module.functions.iter_mut().chain([&mut module.entry]) {
        ir::rewrite_statements(&mut function.body, &mut |stmt| {
            let S::Expr(call) = stmt else {
                return;
            };
            let E::Call(id, args) = &mut call.kind else {
                return;
            };
            let Some(wrapper) = &wrappers[*id] else {
                return;
            };
            if args.values.len() != 2 || args.order[wrapper.file_parameter] != 0 {
                return;
            }
            let text_arg = args.values[1].without_location();
            if !(text_arg.is_string_concat() || matches!(text_arg.kind, E::Str(_))) {
                return;
            }
            let mut values = std::mem::take(&mut args.values);
            if let Some(suffix) = &wrapper.suffix {
                let text = values.pop().unwrap();
                values.push(Expr {
                    ty: ir::Type::Str,
                    kind: E::Binary(
                        ir::Binary::Add,
                        Box::new(text),
                        Box::new(Expr {
                            ty: ir::Type::Str,
                            kind: E::Str(suffix.clone()),
                        }),
                    ),
                });
            }
            *call = Expr {
                ty: ir::Type::Int,
                kind: E::Builtin(Builtin::TextWrite, values),
            };
        });
    }
}

fn match_text_write_wrapper(function: &ir::Function) -> Option<TextWriteWrapper> {
    if function.params.len() != 2 || function.returns != ir::Type::None {
        return None;
    }
    let body = match function.body.as_slice() {
        [body @ .., S::Return(Expr { kind: E::None, .. })] => body,
        body => body,
    };
    let [S::Expr(expr)] = body else {
        return None;
    };
    let E::Builtin(Builtin::TextWrite, args) = &expr.without_location().kind else {
        return None;
    };
    let [file, text] = args.as_slice() else {
        return None;
    };
    let E::Local(file_slot) = file.without_location().kind else {
        return None;
    };
    let (value_slot, suffix) = match_wrapped_text(text, &function.locals)?;
    let file_parameter = function.params.iter().position(|&slot| slot == file_slot)?;
    (function.params[1 - file_parameter] == value_slot).then_some(TextWriteWrapper {
        file_parameter,
        suffix,
    })
}

fn match_wrapped_text(expr: &Expr, locals: &[ir::Type]) -> Option<(usize, Option<String>)> {
    let inner = expr.without_location();
    if let Some(slot) = str_local_slot(inner, locals) {
        return Some((slot, None));
    }
    if let Some((left, right)) = inner.string_addends()
        && let E::Str(suffix) = &right.without_location().kind
        && let Some(slot) = str_local_slot(left, locals)
    {
        return Some((slot, Some(suffix.clone())));
    }
    if let E::Builtin(Builtin::FormatJoin, parts) = &inner.kind
        && let [left, right] = parts.as_slice()
        && let E::Str(suffix) = &right.without_location().kind
        && let Some(slot) = str_local_slot(left, locals)
    {
        return Some((slot, Some(suffix.clone())));
    }
    None
}

fn str_local_slot(expr: &Expr, locals: &[ir::Type]) -> Option<usize> {
    match &expr.without_location().kind {
        E::Local(slot) if locals[*slot] == ir::Type::Str => Some(*slot),
        E::Builtin(Builtin::Str | Builtin::FormatField(_), args)
            if let [arg] = args.as_slice()
                && arg.ty == ir::Type::Str =>
        {
            match arg.without_location().kind {
                E::Local(slot) if locals[slot] == ir::Type::Str => Some(slot),
                _ => None,
            }
        }
        _ => None,
    }
}
