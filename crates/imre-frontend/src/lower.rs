use crate::{Database, ENTRY, span, ssa::Ssa};
use imre_ir::*;
use ruff_python_ast as ast;
use std::collections::HashSet;
use ty_python_core::{FileScopeId, SemanticIndex, scope::NodeWithScopeRef};

mod expr;
mod stmt;

struct Unit<'ast, 'db> {
    ir: Program,
    index: &'db SemanticIndex<'db>,
    definitions: Vec<(ast::StmtFunctionDef<'ast>, Symbol)>,
    shared: HashSet<Symbol>,
}

struct Lower<'a, 'ast, 'db> {
    unit: &'a mut Unit<'ast, 'db>,
    ssa: Ssa,
    scope: FileScopeId,
    locals: HashSet<Symbol>,
    loops: Vec<(BlockId, Option<BlockId>)>,
}

pub(super) fn translate<'db>(
    source: Source,
    suite: ast::Suite<'_>,
    index: &'db SemanticIndex<'db>,
    db: &'db Database,
) -> Result<Program, Problem> {
    let mut ir = Program::default();
    let end = Span::new(0, source.text.len() as u32);
    ir.files.push(source);

    // Module bindings that cannot be observed from another scope are ordinary
    // SSA locals. Global declarations and reads through other scopes share cells.
    let mut shared = HashSet::new();
    for scope in index.scope_ids() {
        let scope = scope.file_scope_id(db);
        if scope.is_global() {
            continue;
        }
        for symbol in index.place_table(scope).symbols() {
            if !symbol.is_local() && !symbol.is_nonlocal() {
                shared.insert(ir.names.intern(symbol.name().as_str()));
            }
        }
    }
    let entry = ir.names.intern("__main__");
    let mut unit = Unit {
        ir,
        index,
        shared,
        definitions: vec![],
    };
    unit.function(None, entry, suite, end)?;
    let mut i = 0;
    while let Some(&(node, name)) = unit.definitions.get(i) {
        unit.function(Some(node), name, node.body(), span(node))?;
        i += 1;
    }
    Ok(unit.ir)
}

impl<'ast> Unit<'ast, '_> {
    fn function(
        &mut self,
        node: Option<ast::StmtFunctionDef<'ast>>,
        name: Symbol,
        suite: ast::Suite<'ast>,
        loc: Span,
    ) -> Result<(), Problem> {
        let scope = node.map_or_else(FileScopeId::global, |f| {
            self.index.node_scope(NodeWithScopeRef::Function(f))
        });
        let mut ssa = Ssa::new();
        let mut params = vec![];
        let mut defaults = vec![];
        let mut positional_only = 0;
        let mut keyword_only = 0;
        if let Some(f) = node {
            for p in f.parameters().items() {
                let key = self.ir.names.intern(p.name().as_str());
                params.push(key);
                if p.default().is_some() {
                    defaults.push(key);
                }
                positional_only += usize::from(p.is_positional_only());
                keyword_only += usize::from(p.is_keyword_only());
                let v = ssa.builder.param(Body::ENTRY, span(p));
                ssa.put(key, v);
            }
        }
        let mut locals = HashSet::new();
        for symbol in self.index.place_table(scope).symbols() {
            if !symbol.is_local() {
                continue;
            }
            let key = self.ir.names.intern(symbol.name().as_str());
            if node.is_none() && self.shared.contains(&key) {
                continue;
            }
            locals.insert(key);
            if !params.contains(&key) {
                let empty = ssa.emit(Op::Unbound(key), &[], loc);
                ssa.put(key, empty);
            }
        }
        let mut lower = Lower {
            unit: self,
            ssa,
            scope,
            locals,
            loops: vec![],
        };
        if let Some(f) = node
            && (f.is_async()
                || f.parameters()
                    .items()
                    .iter()
                    .any(|p| p.is_vararg() || p.is_kwarg()))
        {
            lower.unsupported(loc, "async or variadic function entry");
        }
        lower.suite(suite);
        if lower.ssa.current.is_some() {
            let value = lower.ssa.emit(Op::None, &[], loc);
            lower.ssa.terminate(Term::Return(value), loc);
        }
        let body = lower
            .ssa
            .finish()
            .map_err(|msg| Problem::new(ENTRY, loc, msg))?;
        self.ir.functions.push(Function {
            file: ENTRY,
            name,
            params,
            defaults,
            positional_only,
            keyword_only,
            body,
        });
        Ok(())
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
        if self.locals.contains(&id) {
            self.ssa.put(id, value);
        } else {
            self.ssa.emit(Op::StoreGlobal(id), &[value], at);
        }
    }

    fn load(&mut self, name: &str, at: Span) -> Value {
        let key = self.intern(name);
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
            if name == "__name__" {
                let main = self.intern("__main__");
                return self.ssa.emit(Op::Str(main), &[], at);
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
        let defaults: Vec<_> = f
            .parameters()
            .items()
            .iter()
            .filter_map(|p| p.default())
            .map(|v| self.expr(v))
            .collect();
        let id = Func::at(self.unit.definitions.len() + 1);
        self.unit.definitions.push((f, qualified));
        let mut v = self.ssa.emit(Op::Function(id), &defaults, at);
        for d in decorators.into_iter().rev() {
            v = self.ssa.emit(Op::Call, &[d, v], at);
        }
        (id, v)
    }

    fn truth(&mut self, v: Value, at: Span) -> Value {
        self.ssa.emit(Op::Truth, &[v], at)
    }
}

fn builtin(name: &str) -> Option<Builtin> {
    use Builtin::*;
    Some(match name {
        "print" => Print,
        "range" => Range,
        "len" => Len,
        "int" => Int,
        "bool" => Bool,
        "float" => Float,
        "str" => Str,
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
