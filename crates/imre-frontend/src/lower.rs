use crate::{Database, span, ssa::Ssa};
use imre_ir::*;
use ruff_python_ast as ast;
use std::collections::{HashMap, HashSet};
use ty_python_core::{FileScopeId, SemanticIndex, scope::NodeWithScopeRef};

mod cells;
mod expr;
mod stmt;

/// Keep handles into Ruff's source arena until each body is lowered.
/// Function identities are allocated before visiting the body, so a
/// recursive return type cannot create another declaration.
#[derive(Clone, Copy)]
enum Code<'a> {
    Module(ast::Suite<'a>),
    Function(ast::StmtFunctionDef<'a>),
    Lambda(ast::ExprLambda<'a>),
}

impl<'a> Code<'a> {
    fn parameters(self) -> Option<ast::Parameters<'a>> {
        match self {
            Self::Module(_) => None,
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
    definitions: Vec<(Code<'ast>, Symbol)>,
    shared: Option<HashSet<Symbol>>,
    lexical: HashMap<FileScopeId, cells::Lexical>,
}

/// Straight-line class statements execute in a fresh ordered namespace.
/// Rebinding replaces the value without moving the original name.
#[derive(Default)]
struct Namespace {
    index: std::collections::HashMap<Symbol, usize>,
    values: Vec<(Symbol, Value)>,
}

impl Namespace {
    fn bind(&mut self, key: Symbol, value: Value) {
        let i = *self.index.entry(key).or_insert(self.values.len());
        if i == self.values.len() {
            self.values.push((key, value))
        } else {
            self.values[i].1 = value
        }
    }
    fn get(&self, key: Symbol) -> Option<Value> {
        self.index.get(&key).map(|&i| self.values[i].1)
    }
}

struct Lower<'a, 'ast, 'db> {
    unit: &'a mut Unit<'ast, 'db>,
    ssa: Ssa,
    scope: FileScopeId,
    locals: HashSet<Symbol>,
    cells: HashMap<Symbol, Value>,
    namespace: Option<Namespace>,
    loops: Vec<(BlockId, Option<BlockId>)>,
}

pub(super) fn translate<'ast, 'db>(
    ir: &'ast mut Program,
    module_name: Symbol,
    suite: ast::Suite<'ast>,
    index: &'db SemanticIndex<'db>,
    nested: Option<&[ast::name::Name]>,
    db: &'db Database,
    origin: Option<ty_module_resolver::Module<'db>>,
) -> Result<(), Problem> {
    let file = ir.modules[&module_name].file;
    // Only a private script can exclude names proven local to its initializer.
    // A source module may be observed by other modules at any import boundary.
    let shared = nested.map(|names| names.iter().map(|n| ir.names.intern(n.as_str())).collect());
    let lexical = cells::collect(index, &mut ir.names);
    let mut unit = Unit {
        lexical,
        ir,
        index,
        file,
        module_name,
        db,
        origin,
        shared,
        definitions: vec![],
    };
    unit.function(Code::Module(suite), module_name)?;
    let mut i = 0;
    while let Some(&(node, name)) = unit.definitions.get(i) {
        unit.function(node, name)?;
        i += 1;
    }
    Ok(())
}

impl<'ast> Unit<'ast, '_> {
    fn function(&mut self, code: Code<'ast>, name: Symbol) -> Result<(), Problem> {
        let module = matches!(code, Code::Module(_));
        let (loc, owner) = match code {
            Code::Module(_) => (
                Span::new(0, self.ir.files[self.file.index()].text.len() as u32),
                NodeWithScopeRef::Module,
            ),
            Code::Function(f) => (span(f), NodeWithScopeRef::Function(f)),
            Code::Lambda(f) => (span(f), NodeWithScopeRef::Lambda(f)),
        };
        let scope = if module {
            FileScopeId::global()
        } else {
            self.index
                .try_node_scope(owner)
                .ok_or_else(|| Problem::new(self.file, loc, "missing callable scope"))?
        };
        let mut ssa = Ssa::new();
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
        let mut locals = HashSet::new();
        for symbol in self.index.place_table(scope).symbols() {
            if !symbol.is_local() {
                continue;
            }
            let key = self.ir.names.intern(symbol.name().as_str());
            if module && self.shared.as_ref().is_none_or(|s| s.contains(&key)) {
                continue;
            }
            if cells.contains_key(&key) {
                continue;
            }
            locals.insert(key);
            if !params.iter().any(|p| p.name == key) {
                let empty = ssa.emit(Op::Unbound(key), &[], loc);
                ssa.put(key, empty);
            }
        }
        if module && self.shared.is_none() {
            // The importer supplies these bindings before executing source.
            for key in ["__name__", "__package__", "__file__"] {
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
        };
        if matches!(code, Code::Function(f) if f.is_async()) {
            lower.unsupported(loc, "async function entry");
        }
        match code {
            Code::Module(suite) => lower.suite(suite),
            Code::Function(f) => lower.suite(f.body()),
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

    fn module_constant(&mut self, key: &str) -> Option<Op> {
        Some(match key {
            "__name__" => Op::Str(self.module_name),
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

    fn unsupported(&mut self, loc: Span, operation: &str) -> Value {
        let name = self.intern(operation);
        self.ssa.emit(Op::Unsupported(name), &[], loc)
    }

    fn bind(&mut self, name: &str, value: Value, at: Span) {
        let id = self.intern(name);
        if let Some(namespace) = &mut self.namespace {
            namespace.bind(id, value);
        } else if let Some(&cell) = self.cells.get(&id) {
            self.ssa.emit(Op::StoreCell, &[cell, value], at);
        } else if self.locals.contains(&id) {
            self.ssa.put(id, value);
        } else {
            self.ssa.emit(Op::StoreGlobal(id), &[value], at);
        }
    }

    fn load(&mut self, name: &str, at: Span) -> Value {
        let key = self.intern(name);
        if let Some(value) = self.namespace.as_ref().and_then(|ns| ns.get(key)) {
            return value;
        }
        if let Some(&cell) = self.cells.get(&key) {
            return self.ssa.emit(Op::ReadCell, &[cell], at);
        }
        if self.locals.contains(&key) {
            let binding = self.ssa.read(key, at);
            return self.ssa.emit(Op::ReadLocal(key), &[binding], at);
        }
        let index = self.unit.index;
        if !self.scope.is_global()
            && let Some(place) = index.place_table(self.scope).symbol_id(name)
            && !index.symbol_resolves_to_global_scope(place, self.scope)
        {
            return self.unsupported(at, "captured cell");
        }
        let global = index
            .place_table(FileScopeId::global())
            .symbol_by_name(name);
        if !global.is_some_and(|s| s.is_bound() || s.is_declared()) {
            if self.unit.shared.is_some()
                && let Some(op) = self.unit.module_constant(name)
            {
                return self.ssa.emit(op, &[], at);
            }
            if let Some(builtin) = builtin(name) {
                return self.ssa.emit(Op::Builtin(builtin), &[], at);
            }
        }
        self.ssa.emit(Op::LoadGlobal(key), &[], at)
    }

    fn callable(&mut self, f: ast::StmtFunctionDef<'ast>, qualified: Symbol) -> (Func, Value) {
        let at = span(f);
        let decorators: Vec<_> = f
            .decorator_list()
            .iter()
            .map(|d| self.expr(d.expression()))
            .collect();
        let (id, mut v) = self.define(Code::Function(f), qualified, at);
        for d in decorators.into_iter().rev() {
            v = self.ssa.emit(Op::Call, &[d, v], at);
        }
        (id, v)
    }

    fn define(&mut self, code: Code<'ast>, name: Symbol, at: Span) -> (Func, Value) {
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
            Code::Module(_) => unreachable!(),
        };
        if let Some(scope) = self.unit.index.try_node_scope(owner)
            && let Some(lexical) = self.unit.lexical.get(&scope)
        {
            for name in &lexical.free {
                defaults.push(self.cells[name]);
            }
        }
        self.unit.definitions.push((code, name));
        (id, self.ssa.emit(Op::Function(id), &defaults, at))
    }

    fn truth(&mut self, v: Value, at: Span) -> Value {
        self.ssa.emit(Op::Truth, &[v], at)
    }
}

fn builtin(name: &str) -> Option<Builtin> {
    use Builtin::*;
    Some(match name {
        "print" => Print,
        "object" => Object,
        "range" => Range,
        "len" => Len,
        "int" => Int,
        "bool" => Bool,
        "float" => Float,
        "str" => Str,
        "repr" => Repr,
        "ascii" => Ascii,
        "abs" => Abs,
        "min" => Min,
        "max" => Max,
        "pow" => Pow,
        "divmod" => Divmod,
        "hash" => Hash,
        "list" => List,
        "tuple" => Tuple,
        "set" => Set,
        "dict" => Dict,
        "enumerate" => Enumerate,
        "zip" => Zip,
        "sum" => Sum,
        "all" => All,
        "any" => Any,
        "iter" => Iter,
        "next" => Next,
        "getattr" => GetAttr,
        "setattr" => SetAttr,
        "hasattr" => HasAttr,
        "delattr" => DelAttr,
        "id" => Id,
        "type" => Type,
        "isinstance" => IsInstance,
        _ => return None,
    })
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
