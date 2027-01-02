use crate::{
    Database, span,
    ssa::{Binding, Ssa},
};
use imre_ir::*;
use ruff_python_ast as ast;
use std::collections::{HashMap, HashSet};
use ty_python_core::{FileScopeId, RuntimeBinding, SemanticIndex, scope::NodeWithScopeRef};

mod cells;
mod expr;
mod stmt;
mod unwind;

/// Keep handles into Ruff's source arena until each body is lowered.
/// Function identities are allocated before visiting the body, so a
/// recursive return type cannot create another declaration.
#[derive(Clone, Copy)]
enum Code<'a> {
    Module(ast::Suite<'a>),
    Function(ast::StmtFunctionDef<'a>),
    Lambda(ast::ExprLambda<'a>),
    Generator(ast::ExprGenerator<'a>),
}

impl<'a> Code<'a> {
    fn parameters(self) -> Option<ast::Parameters<'a>> {
        match self {
            Self::Module(_) | Self::Generator(_) => None,
            Self::Function(n) => Some(n.parameters()),
            Self::Lambda(n) => n.parameters(),
        }
    }
}

struct Unit<'ast, 'db> {
    ir: &'ast mut Program,
    file: File,
    module_name: Symbol,
    db: &'db Database,
    origin: Option<ty_module_resolver::Module<'db>>,
    index: &'db SemanticIndex<'db>,
    module: &'ast ruff_db::parsed::ParsedModuleRef,
    definitions: Vec<Code<'ast>>,
    shared: Option<HashSet<Symbol>>,
    nested_writes: &'db [ast::name::Name],
    lexical: HashMap<FileScopeId, cells::Lexical>,
}

/// ty assigns a lookup rule to each name. Namespace values flow through
/// ordinary SSA edges, including loop headers and exceptional exits.
/// Keep source order separately for the static class definition.
struct Namespace {
    scope: FileScopeId,
    bindings: HashMap<Symbol, (RuntimeBinding, bool)>,
    members: Vec<Symbol>,
}

impl Namespace {
    fn slot(&self, name: Symbol) -> Binding {
        Binding::Scoped(self.scope, name)
    }

    fn route(&self, name: Symbol) -> Option<RuntimeBinding> {
        self.bindings.get(&name).map(|&(route, _)| route)
    }

    fn publish(&mut self, name: Symbol) -> Binding {
        let (_, seen) = self.bindings.get_mut(&name).expect("classified name");
        if !std::mem::replace(seen, true) {
            self.members.push(name);
        }
        self.slot(name)
    }
}

struct Lower<'a, 'ast, 'db> {
    unit: &'a mut Unit<'ast, 'db>,
    ssa: Ssa,
    scope: FileScopeId,
    locals: HashMap<Symbol, Binding>,
    cells: HashMap<Symbol, Value>,
    namespace: Option<Namespace>,
    loops: Vec<(BlockId, Option<BlockId>)>,
    cleanup: Vec<unwind::Cleanup>,
}

pub(super) fn translate<'ast, 'db>(
    ir: &'ast mut Program,
    module_name: Symbol,
    module: &'ast ruff_db::parsed::ParsedModuleRef,
    index: &'db SemanticIndex<'db>,
    nested: Option<&'db ty_python_core::NestedModuleReferences>,
    db: &'db Database,
    origin: Option<ty_module_resolver::Module<'db>>,
) -> Result<(), Problem> {
    let file = ir.modules[&module_name].file;
    // Only a private script can exclude names proven local to its initializer.
    // A source module may be observed by other modules at any import boundary.
    let shared = nested.map(|refs| {
        refs.names
            .iter()
            .map(|n| ir.names.intern(n.as_str()))
            .collect()
    });
    let nested_writes = nested.map_or(&[][..], |refs| &refs.writes);
    let lexical = cells::collect(index, &mut ir.names);
    let mut unit = Unit {
        module,
        lexical,
        ir,
        index,
        file,
        module_name,
        db,
        origin,
        shared,
        nested_writes,
        definitions: vec![],
    };
    unit.function(Code::Module(module.suite()))?;
    let mut i = 0;
    while let Some(&node) = unit.definitions.get(i) {
        unit.function(node)?;
        i += 1;
    }
    Ok(())
}

impl<'ast> Unit<'ast, '_> {
    fn qualified(&mut self, scope: FileScopeId) -> Option<Symbol> {
        let path = self.index.runtime_qualname(self.module, scope)?;
        Some(self.ir.names.intern(&path))
    }

    fn function(&mut self, code: Code<'ast>) -> Result<(), Problem> {
        let module = matches!(code, Code::Module(_));
        let (loc, owner) = match code {
            Code::Module(_) => (
                Span::new(0, self.ir.files[self.file.index()].text.len() as u32),
                NodeWithScopeRef::Module,
            ),
            Code::Function(f) => (span(f), NodeWithScopeRef::Function(f)),
            Code::Lambda(f) => (span(f), NodeWithScopeRef::Lambda(f)),
            Code::Generator(g) => (span(g), NodeWithScopeRef::GeneratorExpression(g)),
        };
        let scope = if module {
            FileScopeId::global()
        } else {
            self.index
                .try_node_scope(owner)
                .ok_or_else(|| Problem::new(self.file, loc, "missing callable scope"))?
        };
        let name = if module {
            self.module_name
        } else {
            self.qualified(scope)
                .ok_or_else(|| Problem::new(self.file, loc, "missing callable name"))?
        };
        let doc = match code {
            Code::Module(body) => ty_python_core::definition::runtime_docstring(body),
            Code::Function(f) => ty_python_core::definition::runtime_docstring(f.body()),
            Code::Lambda(_) | Code::Generator(_) => None,
        };
        let documented = doc.is_some();
        if let Some(text) = doc {
            let f = Func::at(self.ir.functions.len());
            let id = self.ir.names.intern(&text);
            self.ir.docstrings.insert(f, id);
        }
        let mut ssa = Ssa::new();
        use ty_python_core::scope::FunctionExecutionKind;
        let execution = if module {
            FunctionExecutionKind::Regular
        } else {
            let asynchronous = matches!(code,Code::Function(f) if f.is_async());
            scope.function_execution_kind(self.index, asynchronous)
        };
        if matches!(
            execution,
            FunctionExecutionKind::Generator | FunctionExecutionKind::AsyncGenerator
        ) {
            ssa.builder.mark_generator();
        }
        let mut params = vec![];
        let mut defaults = vec![];
        if let Some(parameters) = code.parameters() {
            for p in parameters.items() {
                let key = self.ir.names.intern(p.name().as_str());
                use ast::ParameterKind;
                let mode = match p.kind() {
                    ParameterKind::PositionalOnly => ParamMode::PositionalOnly,
                    ParameterKind::PositionalOrKeyword => ParamMode::PositionalOrKeyword,
                    ParameterKind::Vararg => ParamMode::Varargs,
                    ParameterKind::KeywordOnly => ParamMode::KeywordOnly,
                    ParameterKind::Kwarg => ParamMode::Kwargs,
                };
                params.push(Param { name: key, mode });
                if p.default().is_some() {
                    defaults.push(key);
                }
                let v = ssa.builder.param(Body::ENTRY, span(p));
                ssa.put(key, v);
            }
        }
        // Like Python's implicit .0 parameter, this receives the already
        // acquired iterator. Everything else runs on demand in the frame.
        let generator_input = matches!(code, Code::Generator(_)).then(|| {
            params.push(Param {
                name: self.ir.names.intern(".0"),
                mode: ParamMode::PositionalOnly,
            });
            ssa.builder.param(Body::ENTRY, loc)
        });
        let mut cells = HashMap::new();
        let mut captures = Vec::new();
        if let Some(lexical) = self.lexical.get(&scope) {
            for &n in &lexical.free {
                captures.push(n);
                cells.insert(n, ssa.emit(Op::Capture(n), &[], loc));
            }
            for &n in &lexical.owned {
                let cell = ssa.emit(Op::Cell(n), &[], loc);
                cells.insert(n, cell);
                if params.iter().any(|p| p.name == n) {
                    let value = ssa.read(n, loc);
                    ssa.emit(Op::StoreCell, &[cell, value], loc);
                }
            }
        }
        let mut locals = HashMap::new();
        for symbol in self.index.place_table(scope).symbols() {
            if !symbol.is_local() {
                continue;
            }
            let key = self.ir.names.intern(symbol.name().as_str());
            if module
                && (self.shared.as_ref().is_none_or(|s| s.contains(&key))
                    || matches!(
                        symbol.name().as_str(),
                        "__name__" | "__package__" | "__file__" | "__doc__"
                    ))
            {
                continue;
            }
            if cells.contains_key(&key) {
                continue;
            }
            locals.insert(key, Binding::Local(key));
            if !params.iter().any(|p| p.name == key) {
                let empty = ssa.emit(Op::Unbound(key), &[], loc);
                ssa.put(key, empty);
            }
        }
        if module {
            // Bind before evaluating source, even for a private script
            // that can reassign or delete importer-supplied metadata.
            for key in ["__name__", "__package__", "__file__", "__doc__"] {
                if self.stable_outer(key) {
                    continue;
                }
                let op = self.module_constant(key).unwrap();
                let value = ssa.emit(op, &[], Span::default());
                ssa.emit(
                    Op::StoreGlobal(self.ir.names.intern(key)),
                    &[value],
                    Span::default(),
                );
            }
        }
        let mut lower = Lower {
            unit: self,
            ssa,
            scope,
            locals,
            cells,
            namespace: None,
            loops: vec![],
            cleanup: vec![],
        };
        if matches!(
            execution,
            FunctionExecutionKind::Coroutine | FunctionExecutionKind::AsyncGenerator
        ) {
            lower.unsupported(loc, "async function entry");
        }
        match code {
            Code::Module(suite) => lower.source_body(suite, documented),
            Code::Function(f) => lower.source_body(f.body(), documented),
            Code::Generator(g) => lower.generator_body(g, generator_input.unwrap()),
            Code::Lambda(node) => {
                let value = lower.expr(node.body());
                lower.ssa.terminate(Term::Return(value), span(node.body()));
            }
        }
        if lower.ssa.current.is_some() {
            let value = lower.ssa.emit(Op::None, &[], loc);
            lower.ssa.terminate(Term::Return(value), loc);
        }
        let body = lower
            .ssa
            .finish()
            .map_err(|msg| Problem::new(self.file, loc, msg))?;
        self.ir.functions.push(Function {
            file: self.file,
            name,
            params,
            defaults,
            captures,
            body: body.into(),
        });
        Ok(())
    }

    /// Only private scripts lack writes through module aliases. The
    /// module place table alone misses a name first bound in a function
    /// with a global declaration, including a conditional definition.
    fn stable_outer(&self, name: &str) -> bool {
        self.shared.is_some()
            && !self
                .index
                .place_table(FileScopeId::global())
                .symbol_by_name(name)
                .is_some_and(|s| s.is_bound() || s.is_declared())
            && self
                .nested_writes
                .binary_search_by(|n| n.as_str().cmp(name))
                .is_err()
    }

    fn module_constant(&mut self, key: &str) -> Option<Op> {
        Some(match key {
            "__name__" => Op::Str(self.module_name),
            "__doc__" => self
                .ir
                .docstring(self.ir.modules[&self.module_name].init)
                .map_or(Op::None, Op::Str),
            "__file__" => Op::Str(self.ir.names.intern(&self.ir.files[self.file.index()].name)),
            "__package__" => {
                let module = self.ir.modules[&self.module_name];
                if module.init == Program::ENTRY {
                    Op::None
                } else if module.package {
                    Op::Str(self.module_name)
                } else {
                    let parent = self
                        .ir
                        .name(self.module_name)
                        .rsplit_once('.')
                        .map_or("", |(parent, _)| parent)
                        .to_owned();
                    Op::Str(self.ir.names.intern(&parent))
                }
            }
            _ => return None,
        })
    }
}

impl<'ast> Lower<'_, 'ast, '_> {
    fn intern(&mut self, name: &str) -> Symbol {
        self.unit.ir.names.intern(name)
    }

    fn unsupported_node(&mut self, node: impl ast::AstNode<'ast>, operation: &str) -> Value {
        self.unsupported(span(node), &format!("{operation} ({:?})", node.node_kind()))
    }

    fn unsupported(&mut self, loc: Span, operation: &str) -> Value {
        let name = self.intern(operation);
        self.ssa.emit(Op::Unsupported(name), &[], loc)
    }

    fn bind(&mut self, name: &str, value: Value, at: Span) {
        let id = self.intern(name);
        if let Some(ns) = &mut self.namespace {
            match ns.route(id) {
                Some(RuntimeBinding::ClassLocal) => {
                    self.ssa.put(ns.publish(id), value);
                    return;
                }
                Some(RuntimeBinding::Global) => {
                    self.ssa.emit(Op::StoreGlobal(id), &[value], at);
                    return;
                }
                Some(RuntimeBinding::Enclosing(_)) => {}
                _ => {
                    self.unsupported(at, "unclassified class binding");
                    return;
                }
            }
        }
        if let Some(&cell) = self.cells.get(&id) {
            self.ssa.emit(Op::StoreCell, &[cell, value], at);
        } else if let Some(&slot) = self.locals.get(&id) {
            self.ssa.put(slot, value);
        } else {
            self.ssa.emit(Op::StoreGlobal(id), &[value], at);
        }
    }

    fn load(&mut self, name: &str, at: Span) -> Value {
        let key = self.intern(name);
        if let Some(ns) = &self.namespace {
            match ns.route(key) {
                Some(RuntimeBinding::ClassLocal) => {
                    return self.lookup_namespace(name, key, ns.slot(key), at);
                }
                Some(RuntimeBinding::Global) => return self.load_global(name, key, at),
                Some(RuntimeBinding::MissingNonlocal) => {
                    return self.unsupported(at, "nonlocal without enclosing binding");
                }
                _ => {}
            }
        }
        if let Some(&cell) = self.cells.get(&key) {
            return self.ssa.emit(Op::ReadCell, &[cell], at);
        }
        if let Some(&slot) = self.locals.get(&key) {
            let binding = self.ssa.read(slot, at);
            if self.scope.is_global()
                && matches!(slot, Binding::Local(_))
                && let Some(builtin) = Builtin::named(name)
            {
                let other = self.ssa.emit(Op::Builtin(builtin), &[], at);
                return self.ssa.emit(Op::Fallback, &[binding, other], at);
            }
            return self.ssa.emit(Op::ReadLocal(key), &[binding], at);
        }
        let index = self.unit.index;
        if !self.scope.is_global()
            && let Some(place) = index.place_table(self.scope).symbol_id(name)
            && !index.symbol_resolves_to_global_scope(place, self.scope)
        {
            return self.unsupported(at, "captured cell");
        }
        self.load_global(name, key, at)
    }

    /// Fall back only on the missing edge. Looking up a global may
    /// itself raise, and a class-local name skips intervening functions.
    fn lookup_namespace(&mut self, name: &str, key: Symbol, slot: Binding, at: Span) -> Value {
        let value = self.ssa.read(slot, at);
        // Writes are ordinary Python expressions. Only an incoming
        // block parameter can carry both the sentinel and a value.
        match self.ssa.builder.op(value) {
            Op::Unbound(_) => return self.class_outer(name, key, at),
            Op::Param => {}
            _ => return value,
        }
        let absent = self.ssa.emit(Op::IsUnbound, &[value], at);
        let missing = self.ssa.block();
        let present = self.ssa.block();
        let join = self.ssa.block();
        let out = self.ssa.builder.param(join, at);
        self.ssa.branch(absent, missing, present, at);
        self.ssa.enter(missing);
        let fallback = self.class_outer(name, key, at);
        self.ssa.jump(join, &[fallback], at);
        self.ssa.enter(present);
        let bound = self.ssa.emit(Op::ReadName(key), &[value], at);
        self.ssa.jump(join, &[bound], at);
        self.ssa.enter(join);
        out
    }

    fn class_outer(&mut self, name: &str, key: Symbol, at: Span) -> Value {
        // The old global binding can still be absent here, even when
        // this statement will eventually publish a class of that name.
        // Never synthesize a missing value for an unmodeled builtin.
        if ruff_python_stdlib::builtins::is_python_builtin(name, 14, false)
            || matches!(
                name,
                "__name__"
                    | "__package__"
                    | "__file__"
                    | "__doc__"
                    | "__spec__"
                    | "__loader__"
                    | "__cached__"
                    | "__builtins__"
            )
        {
            self.load_global(name, key, at)
        } else {
            let empty = self.ssa.emit(Op::Unbound(key), &[], at);
            let candidate = self.ssa.emit(Op::LoadGlobal(key), &[empty], at);
            self.ssa.emit(Op::ReadName(key), &[candidate], at)
        }
    }

    fn load_global(&mut self, name: &str, key: Symbol, at: Span) -> Value {
        if self.unit.stable_outer(name) {
            if let Some(op) = self.unit.module_constant(name) {
                return self.ssa.emit(op, &[], at);
            }
            if let Some(builtin) = Builtin::named(name) {
                return self.ssa.emit(Op::Builtin(builtin), &[], at);
            }
        }
        let fallback = Builtin::named(name)
            .map(Op::Builtin)
            .or_else(|| Catalog::builtin_text(name).map(|s| Op::Str(self.intern(s))));
        let outer = fallback.map(|op| self.ssa.emit(op, &[], at));
        self.ssa.emit(Op::LoadGlobal(key), outer.as_slice(), at)
    }

    /// Both explicit deletion and exception-handler cleanup unbind a
    /// name. Cleanup must also succeed after the handler deleted it.
    fn clear_name(&mut self, name: &str, required: bool, at: Span) {
        let key = self.intern(name);
        let route = self.namespace.as_ref().and_then(|ns| ns.route(key));
        if route == Some(RuntimeBinding::MissingNonlocal) {
            self.unsupported(at, "nonlocal without enclosing binding");
            return;
        }
        let global = route == Some(RuntimeBinding::Global);
        let class = self
            .namespace
            .as_ref()
            .filter(|_| route == Some(RuntimeBinding::ClassLocal))
            .map(|ns| ns.slot(key));
        if !global && let Some(slot) = class.or_else(|| self.locals.get(&key).copied()) {
            if required {
                let bound = self.ssa.read(slot, at);
                let read = if class.is_some() {
                    Op::ReadName(key)
                } else {
                    Op::ReadLocal(key)
                };
                self.ssa.emit(read, &[bound], at);
            }
            let empty = self.ssa.emit(Op::Unbound(key), &[], at);
            self.ssa.put(slot, empty);
        } else {
            if !required {
                let value = self.ssa.emit(Op::None, &[], at);
                self.bind(name, value, at);
            }
            if !global && let Some(&cell) = self.cells.get(&key) {
                self.ssa.emit(Op::DeleteCell, &[cell], at);
            } else {
                self.ssa.emit(Op::DeleteGlobal(key), &[], at);
            }
        }
    }

    fn callable(&mut self, f: ast::StmtFunctionDef<'ast>) -> (Func, Value) {
        let at = span(f);
        let decorators: Vec<_> = f
            .decorator_list()
            .iter()
            .map(|d| self.expr(d.expression()))
            .collect();
        let (id, mut v) = self.define(Code::Function(f), at);
        for d in decorators.into_iter().rev() {
            v = self.ssa.emit(Op::Call, &[d, v], at);
        }
        (id, v)
    }

    fn define(&mut self, code: Code<'ast>, at: Span) -> (Func, Value) {
        let mut defaults = vec![];
        if let Some(parameters) = code.parameters() {
            for expr in parameters.items().iter().filter_map(|p| p.default()) {
                defaults.push(self.expr(expr));
            }
        }
        let id = Func::at(
            self.unit.ir.modules[&self.unit.module_name].init.index()
                + self.unit.definitions.len()
                + 1,
        );
        let owner = match code {
            Code::Function(f) => NodeWithScopeRef::Function(f),
            Code::Lambda(f) => NodeWithScopeRef::Lambda(f),
            Code::Generator(g) => NodeWithScopeRef::GeneratorExpression(g),
            Code::Module(_) => unreachable!(),
        };
        if let Some(scope) = self.unit.index.try_node_scope(owner)
            && let Some(lexical) = self.unit.lexical.get(&scope)
        {
            for name in &lexical.free {
                defaults.push(self.cells[name]);
            }
        }
        self.unit.definitions.push(code);
        (id, self.ssa.emit(Op::Function(id), &defaults, at))
    }
}

fn binary(op: ast::Operator) -> Binary {
    use ast::Operator as A;
    match op {
        A::Add => Binary::Add,
        A::Sub => Binary::Sub,
        A::Mult => Binary::Mul,
        A::MatMult => Binary::MatMul,
        A::Div => Binary::TrueDiv,
        A::FloorDiv => Binary::FloorDiv,
        A::Mod => Binary::Rem,
        A::Pow => Binary::Pow,
        A::BitAnd => Binary::And,
        A::BitOr => Binary::Or,
        A::BitXor => Binary::Xor,
        A::LShift => Binary::Shl,
        A::RShift => Binary::Shr,
    }
}
