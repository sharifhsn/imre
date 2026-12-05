//! Emit Imre's fixed, checked module graph through the standalone cilly library.
use crate::ir::{self, Builtin, Expr, ExprKind as E, Statement as S};
use cilly::{
    Access, Assembly, BasicBlock, BranchCond, CILNode, CILRoot, ClassRef, Const, DotnetRuntime,
    Interned, MethodDef, MethodImpl, MethodRef, StaticFieldDesc, Type,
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
    let globals: Vec<_> = (0..module.globals.len())
        .map(|i| asm.add_static(OBJ, format!("_global_{i}"), false, owner, None, false))
        .collect();
    let mut statics = StaticValues::default();
    let mut declarations = Vec::new();
    let mut refs = Vec::new();
    for (i, f) in module.functions.iter().chain([&module.entry]).enumerate() {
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
        refs.push(asm.static_mref(&name, vec![OBJ; f.params.len()], OBJ));
        declarations.push((params, access, name));
    }
    for (i, ((params, access, name), f)) in declarations
        .into_iter()
        .zip(module.functions.iter().chain([&module.entry]))
        .enumerate()
    {
        let body = Body::new(&mut asm, module, runtime, &refs, &globals, &mut statics, f)
            .finish(f)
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
        runtime: DotnetRuntime::Net10,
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
    layouts: HashMap<usize, Interned<StaticFieldDesc>>,
}

struct Body<'a> {
    asm: &'a mut Assembly,
    module: &'a ir::Module,
    runtime: Interned<ClassRef>,
    methods: &'a [Interned<MethodRef>],
    globals: &'a [Interned<StaticFieldDesc>],
    statics: &'a mut StaticValues,
    big_integer: Interned<ClassRef>,
    ranges: crate::ranges::RangeFacts<'a>,
    locals: Vec<Type>,
    result: Slot,
    error: Slot,
    blocks: Vec<Vec<Root>>,
    current: Option<u32>,
}
impl<'a> Body<'a> {
    fn new(
        asm: &'a mut Assembly,
        module: &'a ir::Module,
        runtime: Interned<ClassRef>,
        methods: &'a [Interned<MethodRef>],
        globals: &'a [Interned<StaticFieldDesc>],
        statics: &'a mut StaticValues,
        f: &'a ir::Function,
    ) -> Self {
        let name = asm.alloc_string("System.Numerics.BigInteger");
        let numerics = asm.alloc_string("System.Runtime.Numerics");
        let big_integer = asm.alloc_class_ref(ClassRef::new(name, Some(numerics), true, [].into()));
        let ranges = crate::ranges::analyze_functions(std::iter::once(f));
        let small = ranges.small_locals(f);
        let mut locals = f
            .locals
            .iter()
            .zip(small)
            .map(|(&ty, small)| match ty {
                ir::Type::Int if small => I64,
                ir::Type::Int => Type::ClassRef(big_integer),
                ir::Type::Bool => Type::Bool,
                _ => OBJ,
            })
            .collect::<Vec<_>>();
        let n = locals.len() as u32;
        locals.extend([OBJ, OBJ]);
        Self {
            asm,
            module,
            runtime,
            methods,
            globals,
            statics,
            big_integer,
            ranges,
            locals,
            result: n,
            error: n + 1,
            blocks: vec![vec![]],
            current: Some(0),
        }
    }
    fn finish(mut self, f: &ir::Function) -> Result<MethodImpl> {
        let flow = Flow {
            fail: self.block(),
            ret: self.block(),
            loop_targets: None,
            caught: None,
        };
        for (i, slot) in f.params.iter().enumerate() {
            let arg = self.asm.alloc_node(CILNode::LdArg(i as u32));
            let arg = self.convert(arg, OBJ, self.locals[*slot]);
            self.store(*slot as u32, arg);
        }
        self.suite(&f.body, flow)?;
        if self.current.is_some() {
            let none = self.none();
            self.store(self.result, none);
            self.jump(flow.ret);
        }
        for (block, slot) in [(flow.fail, self.error), (flow.ret, self.result)] {
            self.current = Some(block);
            let node = self.asm.ld_loc(slot);
            let ret = self.asm.alloc_root(CILRoot::Ret(node));
            self.push(ret);
        }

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
    fn big_int_type(&self) -> Type {
        Type::ClassRef(self.big_integer)
    }
    fn local_type(&self, slot: Slot) -> Type {
        self.locals[slot as usize]
    }
    fn value_type(&self, ty: ir::Type) -> Type {
        match ty {
            ir::Type::Int => self.big_int_type(),
            ir::Type::Bool => Type::Bool,
            _ => OBJ,
        }
    }
    fn convert(&mut self, value: Node, from: Type, to: Type) -> Node {
        if from == to {
            return value;
        }
        let big = self.big_int_type();
        match (from, to) {
            (Type::Bool, OBJ) => self.raw("Boolean", &[Type::Bool], OBJ, vec![value]),
            (OBJ, Type::Bool) => self.asm.unbox_any(value, Type::Bool),
            (I64, OBJ) => {
                let value = self.convert(value, I64, big);
                self.asm.box_value(value, big)
            }
            (OBJ, I64) => {
                let value = self.asm.unbox_any(value, big);
                self.convert(value, big, I64)
            }
            (I64, to) if to == big => {
                let sig = self.asm.sig([I64], big);
                let method = self.asm.new_methodref(
                    self.big_integer,
                    "op_Implicit",
                    sig,
                    MethodKind::Static,
                    [],
                );
                self.asm.alloc_node(CILNode::call(method, [value]))
            }
            (from, I64) if from == big => {
                let sig = self.asm.sig([big], I64);
                let method = self.asm.new_methodref(
                    self.big_integer,
                    "op_Explicit",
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
        if self.current.is_some() {
            let r = self.asm.branch(b, 0, None);
            self.push(r);
            self.current = None;
        }
    }
    fn branch(&mut self, cond: Node, yes: u32, no: u32) {
        let r = self.asm.branch(yes, 0, Some(BranchCond::True(cond)));
        self.push(r);
        self.jump(no)
    }
    fn raw(&mut self, name: &str, types: &[Type], out: Type, args: Vec<Node>) -> Node {
        let sig = self.asm.sig(types, out);
        let r = self
            .asm
            .new_methodref(self.runtime, name, sig, MethodKind::Static, []);
        self.asm.alloc_node(CILNode::call(r, args))
    }
    fn text(&mut self, s: &str) -> Node {
        let n = self.asm.ldstr(s);
        self.asm.alloc_node(n)
    }
    fn none(&mut self) -> Node {
        self.raw("None", &[], OBJ, vec![])
    }
    fn nodes(&mut self, args: &[Slot]) -> Vec<Node> {
        args.iter().map(|&s| self.load_as(s, OBJ)).collect()
    }
    fn primitive(&mut self, name: &str, args: &[Slot], out: Type) -> Node {
        let nodes = self.nodes(args);
        self.raw(name, &vec![OBJ; args.len()], out, nodes)
    }
    fn checked(&mut self, n: Node, flow: Flow) -> Slot {
        let s = self.save(n);
        let test = self.primitive("IsFailure", &[s], Type::Bool);
        let bad = self.block();
        let ok = self.block();
        self.branch(test, bad, ok);
        self.current = Some(bad);
        self.copy(self.error, s);
        self.jump(flow.fail);
        self.current = Some(ok);
        s
    }
    fn op(&mut self, name: &str, args: &[Slot], flow: Flow) -> Slot {
        let n = self.primitive(name, args, OBJ);
        self.checked(n, flow)
    }
    /// Emit a helper whose return type carries a Python value only.
    fn value_op(&mut self, name: &str, args: &[Slot]) -> Slot {
        let n = self.primitive(name, args, OBJ);
        self.save(n)
    }
    fn constant(&mut self, name: &str, value: &str) -> Slot {
        let t = self.text(value);
        let n = self.raw(name, &[Type::PlatformString], OBJ, vec![t]);
        self.save(n)
    }
    fn integer(&mut self, value: &str) -> Slot {
        if let Ok(small) = value.parse::<i64>() {
            let constant = self.asm.alloc_node(Const::I64(small));
            return self.save_as(constant, I64);
        }
        let ty = self.big_int_type();
        let field = if let Some(&field) = self.statics.integers.get(value) {
            field
        } else {
            // A CLR type initializer also covers callers of exported Python methods.
            let name = format!("_integer_{}", self.statics.integers.len());
            let owner = self.asm.main_module();
            let field = self.asm.add_static(ty, name, false, owner, None, true);
            let text = self.text(value);
            let integer = self.raw("Integer", &[Type::PlatformString], OBJ, vec![text]);
            let unboxed = self.asm.unbox_any(integer, ty);
            let init = self.asm.set_static_field(field, unboxed);
            self.asm.add_cctor(&[init]);
            self.statics.integers.insert(value.to_owned(), field);
            field
        };
        let node = self.asm.alloc_node(CILNode::LdStaticField(field));
        self.save_as(node, ty)
    }
    fn integer_operator(&mut self, name: &str, args: &[Slot], result: Type) -> Node {
        let ty = self.big_int_type();
        let args = args
            .iter()
            .map(|&arg| self.load_as(arg, ty))
            .collect::<Vec<_>>();
        let signature = self.asm.sig(vec![ty; args.len()], result);
        let method =
            self.asm
                .new_methodref(self.big_integer, name, signature, MethodKind::Static, []);
        self.asm.alloc_node(CILNode::call(method, args))
    }
    fn integer_arithmetic(&mut self, name: &str, args: &[Slot]) -> Slot {
        let ty = self.big_int_type();
        let value = self.integer_operator(name, args, ty);
        self.save_as(value, ty)
    }
    fn get(&mut self, receiver: Slot, index: Slot, flow: Flow) -> Slot {
        let ty = self.big_int_type();
        let receiver = self.load_as(receiver, OBJ);
        let index = self.load_as(index, ty);
        let value = self.raw("GetAt", &[OBJ, ty], OBJ, vec![receiver, index]);
        self.checked(value, flow)
    }
    fn integer_condition(&mut self, op: ast::CmpOp, name: &str, args: &[Slot]) -> Node {
        if !args.iter().all(|&slot| self.local_type(slot) == I64) {
            return self.integer_operator(name, args, Type::Bool);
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
        let a = self.asm.ld_loc(args[0]);
        let b = self.asm.ld_loc(args[1]);
        let value = self.asm.alloc_node(CILNode::BinOp(a, b, operation));
        if invert {
            let zero = self.asm.alloc_node(Const::Bool(false));
            self.asm.alloc_node(CILNode::BinOp(value, zero, BinOp::Eq))
        } else {
            value
        }
    }
    fn truth(&mut self, s: Slot) -> Node {
        match self.local_type(s) {
            Type::Bool => self.asm.ld_loc(s),
            I64 => {
                let value = self.asm.ld_loc(s);
                let zero = self.asm.alloc_node(Const::I64(0));
                let is_zero = self.asm.alloc_node(CILNode::BinOp(value, zero, BinOp::Eq));
                let false_const = self.asm.alloc_node(Const::Bool(false));
                self.asm
                    .alloc_node(CILNode::BinOp(is_zero, false_const, BinOp::Eq))
            }
            _ => self.primitive("Truth", &[s], Type::Bool),
        }
    }
    fn is_none(&mut self, s: Slot) -> Node {
        if self.local_type(s) == OBJ {
            let value = self.asm.ld_loc(s);
            let object = ClassRef::object(self.asm);
            let null = self.asm.alloc_node(Const::Null(object));
            self.asm.alloc_node(CILNode::BinOp(value, null, BinOp::Eq))
        } else {
            self.asm.alloc_node(Const::Bool(false))
        }
    }
    fn compare_condition(
        &mut self,
        op: ast::CmpOp,
        arg_exprs: &[Expr],
        args: &[Slot],
    ) -> Result<(Node, bool)> {
        let (boxed_op, integer_op) = comparison_methods(op)
            .ok_or_else(|| format!("unsupported comparison {op:?}"))?;
        if arg_exprs.iter().all(|arg| arg.ty == ir::Type::Int) {
            return Ok((self.integer_condition(op, integer_op, args), false));
        }
        if matches!(op, ast::CmpOp::Eq | ast::CmpOp::NotEq) {
            let eq = if arg_exprs.iter().all(|arg| arg.ty == ir::Type::Bool) {
                let a = self.load_as(args[0], Type::Bool);
                let b = self.load_as(args[1], Type::Bool);
                self.asm.alloc_node(CILNode::BinOp(a, b, BinOp::Eq))
            } else {
                self.primitive("EqValue", args, Type::Bool)
            };
            return Ok((eq, matches!(op, ast::CmpOp::NotEq)));
        }
        let result = self.primitive(boxed_op, args, OBJ);
        Ok((self.asm.unbox_any(result, Type::Bool), false))
    }
    fn test(&mut self, s: Slot, yes: u32, no: u32) {
        if self.local_type(s) == I64 {
            let value = self.asm.ld_loc(s);
            let zero = self.asm.alloc_node(Const::I64(0));
            let is_zero = self.asm.alloc_node(CILNode::BinOp(value, zero, BinOp::Eq));
            self.branch(is_zero, no, yes);
        } else {
            let t = self.truth(s);
            self.branch(t, yes, no);
        }
    }
    fn branch_expr(&mut self, value: &Expr, flow: Flow, yes: u32, no: u32) -> Result<()> {
        match &value.without_location().kind {
            E::Bool(b) => self.jump(if *b { yes } else { no }),
            E::Local(i) => self.test(*i as u32, yes, no),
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
            E::Compare(arg_exprs, ops) if let [op] = ops.as_slice() => {
                let args = self.operands(arg_exprs, flow)?;
                let (condition, invert) = self.compare_condition(*op, arg_exprs, &args)?;
                if invert {
                    self.branch(condition, no, yes);
                } else {
                    self.branch(condition, yes, no);
                }
            }
            E::Builtin(Builtin::Bool, args) if let [arg] = args.as_slice() => {
                self.branch_expr(arg, flow, yes, no)?;
            }
            E::Builtin(Builtin::IsNone, args) if let [arg] = args.as_slice() => {
                let arg = self.expr(arg, flow)?;
                let is_none = self.is_none(arg);
                self.branch(is_none, yes, no);
            }
            E::Builtin(Builtin::Text(ir::TextOperation::StartsWith), arg_exprs)
                if arg_exprs.len() == 2 =>
            {
                let args = self.operands(arg_exprs, flow)?;
                let matched = self.primitive("StartsWithValue", &args, Type::Bool);
                self.branch(matched, yes, no);
            }
            _ => {
                let condition = self.expr(value, flow)?;
                self.test(condition, yes, no);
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
    fn call(&mut self, index: usize, values: &[Slot], flow: Flow) -> Slot {
        let args = self.nodes(values);
        let n = self
            .asm
            .alloc_node(CILNode::call(self.methods[index], args));
        self.checked(n, flow)
    }
    fn arguments(&mut self, args: &ir::CallArgs, flow: Flow) -> Result<Vec<Slot>> {
        let vals = self.operands(&args.values, flow)?;
        if args.order.len() != vals.len() {
            return Err("unsupported argument binding".into());
        }
        Ok(args.order.iter().map(|i| vals[*i]).collect())
    }
    fn operands(&mut self, values: &[Expr], flow: Flow) -> Result<Vec<Slot>> {
        values.iter().map(|v| self.expr(v, flow)).collect()
    }
    fn list(&mut self, args: &[Slot], flow: Flow) -> Slot {
        let n = self.raw("NewList", &[], OBJ, vec![]);
        let list = self.save(n);
        for &s in args {
            self.op("Append", &[list, s], flow);
        }
        list
    }
    fn expr(&mut self, v: &Expr, flow: Flow) -> Result<Slot> {
        let small = self.ranges.integer(v).is_some();
        self.expr_inner(v.without_location(), flow, small)
            .map_err(|e| {
                if let Some(range) = v.written_range() {
                    format!("{e} at {range:?}")
                } else {
                    e
                }
            })
    }
    fn expr_inner(&mut self, v: &Expr, flow: Flow, small: bool) -> Result<Slot> {
        Ok(match &v.kind {
            E::Local(i) => {
                let n = self.asm.ld_loc(*i as u32);
                self.save_as(n, self.local_type(*i as u32))
            }
            E::Int(n) => self.integer(n),
            E::Str(t) => self.constant("Text", t),
            E::Bool(b) => {
                let value = self.asm.alloc_node(Const::Bool(*b));
                self.save_as(value, Type::Bool)
            }
            E::None => {
                let n = self.none();
                self.save(n)
            }
            E::Binary(op, a, b) => {
                let integers = a.ty == ir::Type::Int && b.ty == ir::Type::Int;
                let a = self.expr(a, flow)?;
                let b = self.expr(b, flow)?;
                let args = &[a, b];
                if small
                    && self.local_type(a) == I64
                    && self.local_type(b) == I64
                    && let Some(binop) = match op {
                        ir::Binary::Add => Some(BinOp::Add),
                        ir::Binary::Subtract => Some(BinOp::Sub),
                        ir::Binary::Multiply => Some(BinOp::Mul),
                        _ => None,
                    }
                {
                    let a = self.asm.ld_loc(a);
                    let b = self.asm.ld_loc(b);
                    let result = self.asm.alloc_node(CILNode::BinOp(a, b, binop));
                    return Ok(self.save_as(result, I64));
                }
                match op {
                    ir::Binary::Add if integers => self.integer_arithmetic("op_Addition", args),
                    ir::Binary::Add => self.value_op("Add", args),
                    ir::Binary::Subtract => self.integer_arithmetic("op_Subtraction", args),
                    ir::Binary::Multiply => self.integer_arithmetic("op_Multiply", args),
                    ir::Binary::Modulo => self.op("Mod", args, flow),
                    ir::Binary::FloorDivide => self.op("FloorDiv", args, flow),
                    _ => return Err("unsupported binary op".into()),
                }
            }
            E::Unary(ast::UnaryOp::USub, x) if x.ty == ir::Type::Int => {
                let x = self.expr(x, flow)?;
                self.integer_arithmetic("op_UnaryNegation", &[x])
            }
            E::Unary(ast::UnaryOp::Not, x) => {
                let x = self.expr(x, flow)?;
                let truth = self.truth(x);
                let false_const = self.asm.alloc_node(Const::Bool(false));
                let negated = self
                    .asm
                    .alloc_node(CILNode::BinOp(truth, false_const, BinOp::Eq));
                self.save_as(negated, Type::Bool)
            }
            E::Unary(ast::UnaryOp::USub, x) => {
                let x = self.expr(x, flow)?;
                self.value_op("Neg", &[x])
            }
            E::Unary(_, _) => return Err("unsupported unary op".into()),
            E::Compare(arg_exprs, ops) => {
                let [op] = ops.as_slice() else {
                    return Err("unsupported comparison chain".into());
                };
                let args = self.operands(arg_exprs, flow)?;
                let (condition, invert) = self.compare_condition(*op, arg_exprs, &args)?;
                let result = if invert {
                    let false_const = self.asm.alloc_node(Const::Bool(false));
                    self.asm
                        .alloc_node(CILNode::BinOp(condition, false_const, BinOp::Eq))
                } else {
                    condition
                };
                self.save_as(result, Type::Bool)
            }
            E::Boolean(and, values) => {
                let out = self.slot(self.value_type(v.ty));
                let done = self.block();
                for (i, v) in values.iter().enumerate() {
                    let s = self.expr(v, flow)?;
                    self.copy(out, s);
                    if i + 1 < values.len() {
                        let next = self.block();
                        if *and {
                            self.test(s, next, done)
                        } else {
                            self.test(s, done, next)
                        };
                        self.current = Some(next);
                    }
                }
                self.jump(done);
                self.current = Some(done);
                out
            }
            E::Conditional(cond, a, b) => {
                let yes = self.block();
                let no = self.block();
                let done = self.block();
                let out = self.slot(self.value_type(v.ty));
                self.branch_expr(cond, flow, yes, no)?;
                for (blk, expr) in [(yes, a), (no, b)] {
                    self.current = Some(blk);
                    let x = self.expr(expr, flow)?;
                    self.copy(out, x);
                    self.jump(done);
                }
                self.current = Some(done);
                out
            }
            E::Scope { body, value, clear } => {
                self.suite(body, flow)?;
                let result = self.expr(value, flow)?;
                self.clear(clear);
                result
            }
            E::Present(x) | E::Unwrap(x) => self.expr(x, flow)?,
            E::Absent(x) => {
                self.expr(x, flow)?;
                let none = self.none();
                self.save(none)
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
                let layout = self.record_layout(c);
                let record = self.raw("RecordWithLayout", &[OBJ], OBJ, vec![layout]);
                let record = self.save(record);
                a.insert(0, record);
                self.call(*initializer, &a, flow);
                record
            }
            E::Field(obj, idx) if matches!(obj.ty, ir::Type::Tuple(_)) => {
                let o = self.expr(obj, flow)?;
                let i = self.integer(&idx.to_string());
                self.get(o, i, flow)
            }
            E::Field(obj, idx) => {
                let (layout, slot) = self.class_field(obj.ty, *idx)?;
                let o = self.expr(obj, flow)?;
                let object = self.load_as(o, OBJ);
                let i32_type = Type::Int(cilly::Int::I32);
                let value = self.raw(
                    "FieldAt",
                    &[OBJ, OBJ, i32_type],
                    OBJ,
                    vec![object, layout, slot],
                );
                self.checked(value, flow)
            }
            E::List(xs) | E::Tuple(xs) => {
                let args = self.operands(xs, flow)?;
                self.list(&args, flow)
            }
            E::Exception { kind, message } => {
                let k = self.constant("Text", exception_name(*kind)?);
                let msg = if let Some(m) = message {
                    self.expr(m, flow)?
                } else {
                    self.constant("Text", "")
                };
                let n = self.primitive("Exception", &[k, msg], OBJ);
                self.save(n)
            }
            E::Builtin(b, args) => self.builtin(b, args, flow)?,
            _ => {
                return Err(format!(
                    "unsupported expression {:?} ({:?})",
                    std::mem::discriminant(&v.kind),
                    v.ty
                ));
            }
        })
    }
    fn builtin(&mut self, b: &Builtin, args: &[Expr], flow: Flow) -> Result<Slot> {
        let a = self.operands(args, flow)?;
        Ok(match b {
            Builtin::ActiveException if a.len() == 0 => {
                flow.caught.ok_or("active exception outside handler")?
            }
            Builtin::GlobalSet(i) if a.len() == 1 => {
                let n = self.load_as(a[0], OBJ);
                let r = self.asm.set_static_field(self.globals[*i], n);
                self.push(r);
                let none = self.none();
                self.save(none)
            }
            Builtin::GlobalGet(i) if a.len() == 0 => {
                let n = self
                    .asm
                    .alloc_node(CILNode::LdStaticField(self.globals[*i]));
                self.save(n)
            }
            Builtin::IsInstance(kinds) if a.len() == 1 => {
                let [ir::InstanceType::Exception(k)] = kinds.as_slice() else {
                    return Err(
                        "only a single builtin exception class is supported by isinstance".into(),
                    );
                };
                let kind = self.constant("Text", exception_name(*k)?);
                let matched = self.primitive("IsExceptionValue", &[a[0], kind], Type::Bool);
                self.save_as(matched, Type::Bool)
            }
            Builtin::ExceptionCause if a.len() == 1 => self.op("Cause", &a, flow),
            Builtin::ExceptionSuppressContext if a.len() == 1 => {
                let suppressed = self.primitive("SuppressedValue", &a, Type::Bool);
                self.save_as(suppressed, Type::Bool)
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
            Builtin::Encode if a.len() == 1 => self.op("Encode", &a, flow),
            Builtin::Decode if a.len() == 1 => self.op("Decode", &a, flow),
            Builtin::Append if a.len() == 2 => self.op("Append", &a, flow),
            Builtin::Str if a.len() == 1 => self.op("Stringify", &a, flow),
            Builtin::Bool if a.len() == 1 => {
                let truth = self.truth(a[0]);
                self.save_as(truth, Type::Bool)
            }
            Builtin::Int(_) if a.len() == 1 => self.op("ToInt", &a, flow),
            Builtin::IsNone if a.len() == 1 => {
                let is_none = self.is_none(a[0]);
                self.save_as(is_none, Type::Bool)
            }
            Builtin::FormatField(_) if a.len() == 1 => self.op("Stringify", &a, flow),
            Builtin::FormatJoin => {
                let list = self.list(&a, flow);
                self.op("JoinText", &[list], flow)
            }
            Builtin::Slice if a.len() == 4 => self.op("Slice", &a, flow),
            Builtin::ListSliceSum if a.len() == 4 => self.op("SliceSum", &a, flow),
            Builtin::StringIntList(_) if a.len() == 1 => self.op("DigitList", &a, flow),
            Builtin::SysArgv if a.len() == 0 => self.op("Argv", &a, flow),
            Builtin::Print if a.len() == 1 => self.op("Print", &a, flow),
            Builtin::Text(ir::TextOperation::StartsWith) if a.len() == 2 => {
                let matched = self.primitive("StartsWithValue", &a, Type::Bool);
                self.save_as(matched, Type::Bool)
            }
            Builtin::StringIter if a.len() == 1 => self.op("StringIter", &a, flow),
            Builtin::TextOpen(mode @ (0 | 1)) if a.len() == 2 => {
                self.op(if *mode == 0 { "OpenRead" } else { "OpenWrite" }, &a, flow)
            }
            Builtin::TextEnter if a.len() == 1 => self.op("Enter", &a, flow),
            Builtin::TextRead if a.len() == 1 => self.op("Read", &a, flow),
            Builtin::TextWrite if a.len() == 2 => self.op("Write", &a, flow),
            Builtin::TextFlush if a.len() == 1 => self.op("Flush", &a, flow),
            Builtin::TextClose if a.len() == 1 => self.op("Close", &a, flow),
            Builtin::Split if a.len() == 1 => self.op("Split", &a, flow),
            Builtin::SplitLines if a.len() == 1 => self.op("SplitLines", &a, flow),
            Builtin::Len if a.len() == 1 => {
                let length = self.primitive("LengthValue", &a, I64);
                self.save_as(length, I64)
            }
            Builtin::SequenceGetInBounds if a.len() == 2 => {
                // Fixed IR only uses this operation after establishing the index bounds.
                let (method, ty) = if self.local_type(a[1]) == I64 {
                    ("GetSmallInBounds", I64)
                } else {
                    ("GetInBounds", self.big_int_type())
                };
                let receiver = self.load_as(a[0], OBJ);
                let index = self.load_as(a[1], ty);
                let node = self.raw(method, &[OBJ, ty], OBJ, vec![receiver, index]);
                self.save(node)
            }
            Builtin::ListGet(_) if a.len() == 2 => self.get(a[0], a[1], flow),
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
            } else if ty == Type::Bool {
                let value = self.asm.alloc_node(Const::Bool(false));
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
                let v = self.expr(x, flow)?;
                self.copy(*i as u32, v)
            }
            S::Scope { body, clear } => {
                self.suite(body, flow)?;
                if self.current.is_some() {
                    self.clear(clear)
                }
            }
            S::SetField(obj, f, value) => {
                let (layout, slot) = self.class_field(obj.ty, f.slot())?;
                let v = self.expr(value, flow)?;
                let o = self.expr(obj, flow)?;
                let object = self.load_as(o, OBJ);
                let value = self.load_as(v, OBJ);
                let i32_type = Type::Int(cilly::Int::I32);
                let result = self.raw(
                    "SetFieldAt",
                    &[OBJ, OBJ, i32_type, OBJ],
                    OBJ,
                    vec![object, layout, slot, value],
                );
                self.checked(result, flow);
            }
            S::Return(x) => {
                let s = self.expr(x, flow)?;
                self.copy(self.result, s);
                self.jump(flow.ret);
            }
            S::Expr(x) => {
                self.expr(x, flow)?;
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
                let mut a = self.operands(args, flow)?;
                if a.len() == 1 {
                    a.insert(0, self.integer("0"));
                }
                if a.len() == 2 {
                    a.push(self.integer("1"));
                }
                let [start, limit, increment] = a.as_slice() else {
                    return Err("invalid range arity".into());
                };
                for (dst, src) in [(*cursor, *start), (*stop, *limit), (*step, *increment)] {
                    self.copy(dst as u32, src);
                }
                let head = self.block();
                let iteration = self.block();
                let bump = self.block();
                let exhausted = self.block();
                let end = self.block();
                self.jump(head);
                self.current = Some(head);
                let c = self.op(
                    "RangeContains",
                    &[*cursor as u32, *stop as u32, *step as u32],
                    flow,
                );
                self.test(c, iteration, exhausted);
                self.current = Some(iteration);
                self.copy(*target as u32, *cursor as u32);
                self.suite(
                    body,
                    Flow {
                        loop_targets: Some((end, bump, exhausted)),
                        ..flow
                    },
                )?;
                self.jump(bump);
                self.current = Some(bump);
                let sum = self.integer_arithmetic("op_Addition", &[*cursor as u32, *step as u32]);
                self.copy(*cursor as u32, sum);
                self.jump(head);
                self.current = Some(exhausted);
                self.suite(orelse, flow)?;
                self.jump(end);
                self.current = Some(end);
            }
            S::IterNext {
                kind: ir::IterNextKind::Utf8Byte,
                iterator,
                key,
                value: None,
                ready,
            } => {
                let i32_type = Type::Int(cilly::Int::I32);
                let next = self.primitive("NextByteValue", &[*iterator as u32], i32_type);
                let next = self.save_as(next, i32_type);
                let byte = self.asm.ld_loc(next);
                // UTF-8 bytes are unsigned. A negative result means exhaustion.
                let end = self.asm.alloc_node(Const::I32(-1));
                let present = self.asm.alloc_node(CILNode::BinOp(byte, end, BinOp::Gt));
                let ready_val = self.convert(present, Type::Bool, self.local_type(*ready as u32));
                self.store(*ready as u32, ready_val);
                let write = self.block();
                let done = self.block();
                self.test(*ready as u32, write, done);
                self.current = Some(write);
                let byte = self
                    .asm
                    .int_cast(byte, cilly::Int::I64, ExtendKind::ZeroExtend);
                let value = self.convert(byte, I64, self.local_type(*key as u32));
                self.store(*key as u32, value);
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
                let v = if let Some(r) = payload {
                    let e = self.expr(&r.exception, flow)?;
                    let cause = if let Some(c) = &r.cause {
                        self.expr(c, flow)?
                    } else {
                        let n = self.none();
                        self.save(n)
                    };
                    let n = self.primitive(
                        if r.cause.is_some() {
                            "RaiseFrom"
                        } else {
                            "Raise"
                        },
                        &[e, cause],
                        OBJ,
                    );
                    self.save(n)
                } else {
                    let e = flow.caught.ok_or("bare raise outside handler")?;
                    let n = self.primitive("Reraise", &[e], OBJ);
                    self.save(n)
                };
                self.copy(self.error, v);
                self.jump(flow.fail);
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
                            Some(self.error)
                        } else if from == ret {
                            Some(self.result)
                        } else {
                            None
                        };
                        let saved = pending.map(|s| {
                            let n = self.asm.ld_loc(s);
                            self.save(n)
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
        let failure = self.asm.ld_loc(self.error);
        let saved = self.save(failure);
        let n = self.primitive("ErrorOf", &[saved], OBJ);
        let error = self.save(n);
        for h in handlers {
            let handler = self.block();
            let next = self.block();
            let kinds = match &h.matcher {
                ir::ExceptionMatcher::Any => vec![],
                ir::ExceptionMatcher::Categories(v) => v.clone(),
                ir::ExceptionMatcher::WrittenCategory(i, ..) => vec![*i],
                _ => return Err("unsupported exception matcher".into()),
            };
            for k in kinds {
                let kind = self.constant("Text", exception_name(k)?);
                let mismatch = self.block();
                let cond = self.primitive("Matches", &[error, kind], Type::Bool);
                self.branch(cond, handler, mismatch);
                self.current = Some(mismatch);
            }
            if matches!(h.matcher, ir::ExceptionMatcher::Any) {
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
            self.current = Some(next);
        }
        self.copy(self.error, saved);
        self.jump(flow.fail);
        self.current = Some(done);
        Ok(())
    }
}
fn exception_name(k: u32) -> Result<&'static str> {
    imre_ast::exceptions::Kind::try_from_raw(k)
        .map(|v| v.name())
        .ok_or_else(|| format!("unknown exception category {k}"))
}

fn comparison_methods(op: ast::CmpOp) -> Option<(&'static str, &'static str)> {
    Some(match op {
        ast::CmpOp::Eq => ("Eq", "op_Equality"),
        ast::CmpOp::NotEq => ("Ne", "op_Inequality"),
        ast::CmpOp::Lt => ("Lt", "op_LessThan"),
        ast::CmpOp::LtE => ("Le", "op_LessThanOrEqual"),
        ast::CmpOp::Gt => ("Gt", "op_GreaterThan"),
        ast::CmpOp::GtE => ("Ge", "op_GreaterThanOrEqual"),
        _ => return None,
    })
}
