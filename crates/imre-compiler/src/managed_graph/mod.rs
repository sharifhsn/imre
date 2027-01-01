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

mod analysis;
mod body;
mod branch;
mod builtins;
mod expr;
mod flat;
mod hoist;
mod records;
mod spec_i64;
mod stmt;
mod text_writes;
mod treeshake;

use analysis::*;
use hoist::*;
use records::{RecordClassInfo, emit_record_classes};
use spec_i64::*;
use text_writes::forward_text_writes;
pub use treeshake::ManagedRuntimeFeatures;

/// Compile a checked file graph to a .NET application image and required runtime feature set.
pub fn compile_application_with_runtime(
    entry: &Path,
    root: Option<&Path>,
    name: &str,
    options: &crate::CompileOptions,
) -> Result<(Vec<u8>, ManagedRuntimeFeatures)> {
    let mut probes = crate::modules::SiteProbes::default();
    let mut graph = options.load_graph(entry, root, Default::default(), &mut probes)?;
    graph.plain_native = options.plain_native;
    let mut fixed = crate::checked_lower_with(&mut graph, None)?;
    crate::verify::module(&fixed.ir.0)?;
    if !options.plain_native {
        crate::loop_fusion::specialize(&mut fixed.ir.0);
        crate::verify_after(&fixed.ir.0, "managed loop fusion")?;
        crate::record_copies::scalarize(&mut fixed.ir.0);
        crate::verify_after(&fixed.ir.0, "managed record copy scalarization")?;
        let escapes = crate::escape::run(&mut fixed.ir.0);
        crate::verify_after(&fixed.ir.0, "managed escape analysis")?;
        crate::tuples::scalarize(&mut fixed.ir.0);
        crate::verify_after(&fixed.ir.0, "managed tuple scalarization")?;
        crate::escape::report(&fixed.ir.0, escapes);
        crate::escape::dump(&fixed.ir.0, "after escape analysis and tuple scalarization");
        crate::digit_sums::specialize(&mut fixed.ir.0);
        crate::verify_after(&fixed.ir.0, "managed digit reduction fusion")?;
        forward_text_writes(&mut fixed.ir.0);
        crate::verify_after(&fixed.ir.0, "managed text write forwarding")?;
        crate::split_fields::specialize(&mut fixed.ir.0);
        crate::verify_after(&fixed.ir.0, "managed split field specialization")?;
        crate::list_bounds::specialize(&mut fixed.ir.0);
        crate::verify_after(&fixed.ir.0, "managed list bounds specialization")?;
        crate::range_specialization::specialize(&mut fixed.ir.0);
        crate::verify_after(&fixed.ir.0, "managed range specialization")?;
        crate::reductions::specialize(&mut fixed.ir.0);
        crate::verify_after(&fixed.ir.0, "managed reduction specialization")?;
    }
    emit(&graph, &fixed, name)
}

/// Compile a checked file graph to a .NET application image.
pub fn compile_application(
    entry: &Path,
    root: Option<&Path>,
    name: &str,
    options: &crate::CompileOptions,
) -> Result<Vec<u8>> {
    compile_application_with_runtime(entry, root, name, options).map(|(image, _)| image)
}

fn emit(
    graph: &crate::modules::SourceGraph,
    fixed: &crate::FixedProgram,
    name: &str,
) -> Result<(Vec<u8>, ManagedRuntimeFeatures)> {
    let (module, owners) = &fixed.ir;
    let mut asm = Assembly::default();
    let owner = asm.main_module();
    let support = asm.alloc_string("Imre.Managed");
    let sys_runtime = asm.alloc_string("System.Runtime");
    let sys_collections = asm.alloc_string("System.Collections");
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
    let str_int_map_name = asm.alloc_string("Imre.Managed.StrIntMap");
    let str_int_map = asm.alloc_class_ref(ClassRef::new(
        str_int_map_name,
        Some(support),
        false,
        [].into(),
    ));
    let py_dict_name = asm.alloc_string("Imre.Managed.PyDict");
    let py_dict = asm.alloc_class_ref(ClassRef::new(py_dict_name, Some(support), false, [].into()));
    let py_set_name = asm.alloc_string("Imre.Managed.PySet");
    let py_set = asm.alloc_class_ref(ClassRef::new(py_set_name, Some(support), false, [].into()));
    let py_byte_array_name = asm.alloc_string("Imre.Managed.PyByteArray");
    let py_byte_array = asm.alloc_class_ref(ClassRef::new(
        py_byte_array_name,
        Some(support),
        false,
        [].into(),
    ));
    let list_name = asm.alloc_string("System.Collections.Generic.List");
    let obj_list = asm.alloc_class_ref(ClassRef::new(
        list_name,
        Some(sys_collections),
        false,
        [OBJ].into(),
    ));
    let string_name = asm.alloc_string("System.String");
    let string_ref = asm.alloc_class_ref(ClassRef::new(
        string_name,
        Some(sys_runtime),
        false,
        [].into(),
    ));
    let types = ManagedTypes {
        py_int,
        py_int_list,
        str_int_map,
        py_dict,
        py_set,
        py_byte_array,
        obj_list,
        string_ref,
    };
    // Entry-module top-level functions are exported with `object` signatures; this
    // mirrors the export decision in the declaration loop below.
    let public: Vec<bool> = (0..=module.functions.len())
        .map(|i| {
            i == module.functions.len()
                || fixed.declaration_ranges.get(i).is_some_and(|range| {
                    owners[i] == graph.entry
                        && graph.modules[owners[i]]
                            .parsed
                            .suite()
                            .iter()
                            .any(|s| matches!(s.classify(), ruff_python_ast::StmtKind::FunctionDef(d) if d.range() == *range))
                })
        })
        .collect();
    let record_classes = emit_record_classes(&mut asm, module, support, runtime, types, &public)?;
    let fields = RuntimeFields::new(&mut asm, runtime, py_int, py_int_list);
    // Globals of unboxed value types (e.g. escape-analysis return slots) get
    // typed static fields, so reads and writes avoid boxing.
    let global_types: Vec<Type> = module
        .globals
        .iter()
        .map(|&ty| typed_global(module, ty, types, &record_classes))
        .collect();
    let globals: Vec<_> = global_types
        .iter()
        .enumerate()
        .map(|(i, &ty)| asm.add_static(ty, format!("_global_{i}"), false, owner, None, false))
        .collect();
    let mut statics = StaticValues::default();
    let all_functions: Vec<&ir::Function> =
        module.functions.iter().chain([&module.entry]).collect();
    let function_ranges: Vec<_> = all_functions
        .iter()
        .map(|&f| crate::ranges::analyze_functions(std::iter::once(f)))
        .collect();
    let mut all_local_types: Vec<_> = all_functions
        .iter()
        .zip(&function_ranges)
        .map(|(&f, ranges)| managed_local_types(module, f, ranges, types, &record_classes))
        .collect();
    // Struct-record locals read from typed lists become `ref C` into the list's array.
    let is_struct = |c: usize| {
        record_classes
            .get(c)
            .and_then(Option::as_ref)
            .is_some_and(|rec| rec.ctor_ref.is_none())
    };
    let mut ref_locals = 0usize;
    for (i, &f) in all_functions.iter().enumerate() {
        for (slot, is_ref) in flat::element_ref_locals(module, f, &is_struct)
            .into_iter()
            .enumerate()
        {
            if is_ref {
                let value = all_local_types[i][slot];
                all_local_types[i][slot] = Type::Ref(asm.alloc_type(value));
                ref_locals += 1;
            }
        }
    }
    if std::env::var_os("IMRE_FLAT_STATS").is_some_and(|v| !v.is_empty() && v != "0") {
        eprintln!("imre flat: ref locals {ref_locals}");
    }
    let mut called_internally = vec![false; module.functions.len()];
    for &f in &all_functions {
        crate::ir::walk_expressions(&f.body, &mut |expr| match &expr.kind {
            E::Call(index, _)
            | E::Construct {
                initializer: index, ..
            } => {
                if let Some(flag) = called_internally.get_mut(*index) {
                    *flag = true;
                }
            }
            _ => {}
        });
    }
    let can_fail = analyze_can_fail(module, &all_functions, &function_ranges, &all_local_types);
    // Value-type records return by value or through the typed out-result protocol, which
    // speculative clones (`object` results on their fallible slow path) do not carry.
    let returns_struct: Vec<bool> = all_functions
        .iter()
        .map(|f| match f.returns {
            ir::Type::Class(c) => record_classes
                .get(c)
                .and_then(Option::as_ref)
                .is_some_and(|rec| rec.ctor_ref.is_none()),
            _ => false,
        })
        .collect();
    let spec_analysis = analyze_spec_i64(
        module,
        &all_functions,
        &function_ranges,
        &all_local_types,
        py_int,
        &returns_struct,
    );
    let mut declarations = Vec::new();
    let mut refs = Vec::new();
    let mut method_params = Vec::new();
    let mut method_returns = Vec::new();
    let mut method_returns_none = Vec::new();
    let mut out_results: Vec<Option<Type>> = Vec::new();
    let mut spec_plans: Vec<Option<SpecFunctionInfo>> = Vec::with_capacity(all_functions.len());
    for (i, &f) in all_functions.iter().enumerate() {
        let local_types = &all_local_types[i];
        let def = fixed.declaration_ranges.get(i).and_then(|range| {
            let source = &graph.modules[owners[i]];
            source
                .parsed
                .suite()
                .iter()
                .find_map(|s| match s.classify() {
                    ruff_python_ast::StmtKind::FunctionDef(d) if d.range() == *range => Some(d),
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
        let value_ret = match f.returns {
            ir::Type::None => Type::Void,
            ir::Type::Int => {
                if returns_all_small(f, &function_ranges[i]) {
                    I64
                } else {
                    Type::ClassRef(types.py_int)
                }
            }
            other => managed_ir_type(module, other, types, &record_classes),
        };
        // Typed fallible returns: a private, non-speculated function that can raise returns
        // its failure (`null` = success) and writes a typed result through a trailing `ref T`,
        // so ints, bools and records never round-trip through `object`.
        let out_result = !is_entry
            && can_fail[i]
            && access == Access::Private
            && !spec_analysis.eligible[i]
            && value_ret != Type::Void
            && value_ret != OBJ;
        out_results.push(out_result.then_some(value_ret));
        let internal_ret = if is_entry || can_fail[i] {
            OBJ
        } else {
            value_ret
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
                (
                    name.clone(),
                    params,
                    Access::Private,
                    typed_params,
                    internal_ret,
                    None,
                )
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
        let wrapper_ref = if let Some(Some(value_ty)) = out_results.last() {
            let out_ty = asm.alloc_type(*value_ty);
            let mut sig_params = parameter_types.clone();
            sig_params.push(Type::Ref(out_ty));
            asm.static_mref(&impl_name, sig_params, ret_type)
        } else {
            asm.static_mref(&impl_name, parameter_types.clone(), ret_type)
        };
        let spec_plan = if spec_analysis.eligible[i] {
            let spec_params: Vec<Type> = f
                .params
                .iter()
                .map(|&slot| {
                    if f.locals[slot] == ir::Type::Int {
                        I64
                    } else {
                        all_local_types[i][slot]
                    }
                })
                .collect();
            let spec_ret_val_ty = match f.returns {
                ir::Type::None => Type::Void,
                ir::Type::Int => I64,
                other => managed_ir_type(module, other, types, &record_classes),
            };
            let has_deopt = spec_analysis.has_deopt[i];
            let (spec_method_ret, has_out_result) = if !can_fail[i] && !has_deopt {
                (spec_ret_val_ty, false)
            } else if !can_fail[i] && has_deopt {
                (Type::Bool, !returns_none)
            } else {
                (OBJ, !returns_none)
            };
            let mut full_spec_params = spec_params.clone();
            if has_out_result {
                let out_ty = asm.alloc_type(spec_ret_val_ty);
                full_spec_params.push(Type::Ref(out_ty));
            }
            let spec_ref = asm.static_mref(
                &format!("__imre_spec_{i}"),
                full_spec_params,
                spec_method_ret,
            );
            let slow_ref = asm.static_mref(
                &format!("__imre_slow_{i}"),
                parameter_types.clone(),
                ret_type,
            );
            Some(SpecFunctionInfo {
                spec_ref,
                slow_ref,
                spec_params,
                spec_ret_val_ty,
                spec_method_ret,
                has_out_result,
                can_fail: can_fail[i],
                has_deopt,
                returns_none,
            })
        } else {
            None
        };
        refs.push(wrapper_ref);
        method_params.push(parameter_types);
        method_returns.push(out_results.last().copied().flatten().unwrap_or(ret_type));
        method_returns_none.push(returns_none);
        spec_plans.push(spec_plan);
        declarations.push((impl_params, impl_access, name, public_wrapper));
    }
    for (i, ((((params, access, name, public_wrapper), &f), ranges), local_types)) in declarations
        .into_iter()
        .zip(&all_functions)
        .zip(function_ranges)
        .zip(all_local_types)
        .enumerate()
    {
        if let Some(plan) = spec_plans[i].clone() {
            // 1. Entry-guard dispatch wrapper at `refs[i]` (keeps exact original signature/access).
            emit_spec_dispatch_wrapper(
                &mut asm,
                owner,
                types,
                fields,
                refs[i],
                access,
                params,
                &method_params[i],
                method_returns[i],
                &plan,
            );
            // 2. Speculative Int64 + raw `long[]` fast body at `plan.spec_ref`.
            // Same managed local types as the generic body, with `int` locals unboxed to Int64.
            let spec_locals: Vec<Type> = local_types
                .iter()
                .zip(&f.locals)
                .map(|(&managed, &ty)| if ty == ir::Type::Int { I64 } else { managed })
                .collect();
            let spec_ranges = crate::ranges::analyze_functions(std::iter::once(f));
            let spec_body = Body::new(
                &mut asm,
                module,
                runtime,
                types,
                fields,
                &record_classes,
                &refs,
                &method_params,
                &method_returns,
                &can_fail,
                &method_returns_none,
                &spec_plans,
                &spec_analysis.effects,
                &globals,
                &mut statics,
                spec_ranges,
                spec_locals,
                plan.spec_method_ret,
                plan.spec_ret_val_ty,
                plan.can_fail,
                plan.returns_none,
                function_has_try(f),
                true,
                plan.has_deopt,
                plan.has_out_result.then_some(f.params.len() as u32),
            )
            .finish(f, false)
            .map_err(|e| format!("{name} (spec): {e}"))?;
            let spec_reference = &asm[plan.spec_ref];
            let spec_param_names = vec![None; f.params.len() + usize::from(plan.has_out_result)];
            asm.new_method(MethodDef::new(
                Access::Private,
                owner,
                spec_reference.name(),
                spec_reference.sig(),
                MethodKind::Static,
                spec_body,
                spec_param_names,
            ));
            // 3. Cold arbitrary-precision fallback body at `plan.slow_ref`.
            let slow_body = Body::new(
                &mut asm,
                module,
                runtime,
                types,
                fields,
                &record_classes,
                &refs,
                &method_params,
                &method_returns,
                &can_fail,
                &method_returns_none,
                &spec_plans,
                &spec_analysis.effects,
                &globals,
                &mut statics,
                ranges,
                local_types,
                method_returns[i],
                method_returns[i],
                can_fail[i],
                method_returns_none[i],
                function_has_try(f),
                false,
                false,
                None,
            )
            .finish(f, access == Access::Public)
            .map_err(|e| format!("{name}: {e}"))?;
            let slow_reference = &asm[plan.slow_ref];
            asm.new_method(MethodDef::new(
                Access::Private,
                owner,
                slow_reference.name(),
                slow_reference.sig(),
                MethodKind::Static,
                slow_body,
                vec![None; f.params.len()],
            ));
        } else {
            let body = Body::new(
                &mut asm,
                module,
                runtime,
                types,
                fields,
                &record_classes,
                &refs,
                &method_params,
                &method_returns,
                &can_fail,
                &method_returns_none,
                &spec_plans,
                &spec_analysis.effects,
                &globals,
                &mut statics,
                ranges,
                local_types,
                if out_results[i].is_some() {
                    OBJ
                } else {
                    method_returns[i]
                },
                method_returns[i],
                can_fail[i],
                method_returns_none[i],
                function_has_try(f),
                false,
                false,
                out_results[i].map(|_| f.params.len() as u32),
            )
            .finish(f, access == Access::Public)
            .map_err(|e| format!("{name}: {e}"))?;
            let mut params = params;
            if out_results[i].is_some() {
                params.push(None);
            }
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
        }
        if let Some((public_name, public_params)) = public_wrapper {
            emit_public_wrapper(
                &mut asm,
                owner,
                runtime,
                types,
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
    // cilly's IL optimizer costs 5-9% of a build, and RyuJIT re-optimizes the IL anyway: skipping it
    // showed no run-time regression beyond noise on the suite (ledger: cilly-fuel-probe). The `.NET`
    // target runs source-to-result, so compile time counts. IMRE_CILLY_OPT=1 restores the optimizer.
    if std::env::var_os("IMRE_CILLY_OPT").is_some_and(|value| value == "1") {
        asm.opt(&mut asm.default_fuel());
    }
    let ready = asm.verify_for_export().map_err(|e| e.to_string())?;
    let features = treeshake::collect_runtime_features(&ready);
    let (image, _) = ready.try_render_pe(&options).map_err(|e| e.to_string())?;
    Ok((image, features))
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

#[derive(Clone, Copy)]
struct ManagedTypes {
    py_int: Interned<ClassRef>,
    py_int_list: Interned<ClassRef>,
    str_int_map: Interned<ClassRef>,
    py_dict: Interned<ClassRef>,
    py_set: Interned<ClassRef>,
    py_byte_array: Interned<ClassRef>,
    obj_list: Interned<ClassRef>,
    string_ref: Interned<ClassRef>,
}

fn is_str_int_dict(module: &ir::Module, ty: ir::Type) -> bool {
    module.types.mapping(ty) == Some((ir::Type::Str, ir::Type::Int))
}

fn managed_ir_type(
    module: &ir::Module,
    ty: ir::Type,
    types: ManagedTypes,
    record_classes: &[Option<RecordClassInfo>],
) -> Type {
    match ty {
        ir::Type::Int => Type::ClassRef(types.py_int),
        ir::Type::Bool => Type::Bool,
        ir::Type::Str => Type::PlatformString,
        ir::Type::ListInt => Type::ClassRef(types.py_int_list),
        ir::Type::List(_)
            if let Some((c, true)) = flat::carried_class(module, ty)
                && let Some(list) = record_classes
                    .get(c)
                    .and_then(Option::as_ref)
                    .and_then(|rec| rec.list) =>
        {
            Type::ClassRef(list.class_ref)
        }
        ir::Type::List(_) | ir::Type::Tuple(_) => Type::ClassRef(types.obj_list),
        ir::Type::Dict(_) if is_str_int_dict(module, ty) => Type::ClassRef(types.str_int_map),
        ir::Type::Dict(_) => Type::ClassRef(types.py_dict),
        ir::Type::Set(_) => Type::ClassRef(types.py_set),
        ir::Type::ByteArray => Type::ClassRef(types.py_byte_array),
        ir::Type::Class(c) => record_classes
            .get(c)
            .and_then(Option::as_ref)
            .map_or(OBJ, |rec| Type::ClassRef(rec.class_ref)),
        _ => OBJ,
    }
}

/// Static field type for a module global: exact for int/bool/str, else object.
fn typed_global(
    module: &ir::Module,
    ty: ir::Type,
    types: ManagedTypes,
    record_classes: &[Option<RecordClassInfo>],
) -> Type {
    match ty {
        ir::Type::Int | ir::Type::Bool | ir::Type::Str => {
            managed_ir_type(module, ty, types, record_classes)
        }
        _ => OBJ,
    }
}

fn managed_local_types(
    module: &ir::Module,
    f: &ir::Function,
    ranges: &crate::ranges::RangeFacts<'_>,
    types: ManagedTypes,
    record_classes: &[Option<RecordClassInfo>],
) -> Vec<Type> {
    f.locals
        .iter()
        .zip(ranges.small_locals(f))
        .map(|(&ty, small)| match ty {
            ir::Type::Int if small => I64,
            other => managed_ir_type(module, other, types, record_classes),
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
    spec_plans: &'a [Option<SpecFunctionInfo>],
    func_effects: &'a [FuncEffects],
    globals: &'a [Interned<StaticFieldDesc>],
    statics: &'a mut StaticValues,
    types: ManagedTypes,
    fields: RuntimeFields,
    record_classes: &'a [Option<RecordClassInfo>],
    ranges: crate::ranges::RangeFacts<'a>,
    ir_local_types: &'a [ir::Type],
    locals: Vec<Type>,
    definitely_assigned: Vec<bool>,
    local_aliases: LocalAliasInfo,
    hoisted_int_lists: std::collections::HashMap<Slot, HoistedIntList>,
    ret_type: Type,
    spec_ret_val_ty: Type,
    can_fail: bool,
    returns_none: bool,
    spec_mode: bool,
    spec_has_deopt: bool,
    spec_deopt: Option<u32>,
    spec_out_result_arg: Option<u32>,
    result: Option<Slot>,
    error: Option<Slot>,
    invalid_fail_edge: bool,
    blocks: Vec<Vec<Root>>,
    current: Option<u32>,
}

#[allow(clippy::too_many_arguments)]
fn emit_public_wrapper(
    asm: &mut Assembly,
    owner: cilly::class::ClassDefIdx,
    runtime: Interned<ClassRef>,
    types: ManagedTypes,
    public_name: &str,
    param_names: Vec<Option<Interned<cilly::IString>>>,
    impl_ref: Interned<MethodRef>,
    impl_params: &[Type],
    impl_ret: Type,
) {
    let py_int = types.py_int;
    let py_int_list = types.py_int_list;
    let str_int_map = types.str_int_map;
    let py_int_ty = Type::ClassRef(py_int);
    let py_int_list_ty = Type::ClassRef(py_int_list);
    let str_int_map_ty = Type::ClassRef(str_int_map);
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
        } else if target == str_int_map_ty {
            let from_sig = asm.sig([OBJ], str_int_map_ty);
            let from_method =
                asm.new_methodref(str_int_map, "FromObject", from_sig, MethodKind::Static, []);
            asm.alloc_node(CILNode::call(from_method, [arg]))
        } else if target == Type::PlatformString {
            asm.checked_cast(arg, types.string_ref)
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
