use super::{Lower, binary, span, unwind::Exit};
use imre_ir::*;
use ruff_python_ast::{self as ast, Expr, ExprKind as E, StmtKind as S};
use ty_module_resolver::ModuleName;

/// Evaluate an augmented receiver and any index exactly once, before the RHS.
enum Place<'a> {
    Name(&'a str),
    Field(Value, Symbol),
    Index(Value, Value),
}

impl<'ast> Lower<'_, 'ast, '_> {
    fn address(&mut self, expr: Expr<'ast>) -> Option<Place<'ast>> {
        match expr.classify() {
            E::Name(n) => Some(Place::Name(n.id())),
            E::Attribute(a) => Some(Place::Field(
                self.expr(a.value()),
                self.intern(a.attr().as_str()),
            )),
            E::Subscript(s) => Some(Place::Index(self.expr(s.value()), self.expr(s.slice()))),
            _ => None,
        }
    }

    fn put(&mut self, place: Place<'ast>, value: Value, at: Span) {
        match place {
            Place::Name(n) => self.bind(n, value, at),
            Place::Field(obj, n) => {
                self.ssa.emit(Op::Set(n), &[obj, value], at);
            }
            Place::Index(obj, idx) => {
                self.ssa.emit(Op::SetIndex, &[obj, idx, value], at);
            }
        }
    }

    pub(super) fn store(&mut self, target: Expr<'ast>, value: Value) {
        let at = span(target);
        if let Some(place) = self.address(target) {
            self.put(place, value, at);
            return;
        }
        let items = match target.classify() {
            E::Tuple(t) => t.elts(),
            E::List(l) => l.elts(),
            _ => {
                self.unsupported(at, "assignment target");
                return;
            }
        };
        let unpack = self.ssa.emit(Op::Unpack(items.len() as u32), &[value], at);
        for (i, item) in items.iter().enumerate() {
            let part = self.ssa.emit(Op::Project(i as u32), &[unpack], span(item));
            self.store(item, part);
        }
    }

    fn delete(&mut self, target: Expr<'ast>) {
        let at = span(target);
        match self.address(target) {
            Some(Place::Name(n)) => self.clear_name(n, true, at),
            Some(Place::Field(obj, n)) => {
                self.ssa.emit(Op::Delete(n), &[obj], at);
            }
            Some(Place::Index(obj, key)) => {
                self.ssa.emit(Op::DeleteIndex, &[obj, key], at);
            }
            None => {
                let items = match target.classify() {
                    E::Tuple(t) => t.elts(),
                    E::List(l) => l.elts(),
                    _ => {
                        self.unsupported(at, "deletion target");
                        return;
                    }
                };
                for item in items {
                    self.delete(item);
                }
            }
        }
    }

    pub(super) fn suite(&mut self, suite: ast::Suite<'ast>) {
        self.source_body(suite, false);
    }

    pub(super) fn source_body(&mut self, suite: ast::Suite<'ast>, documented: bool) {
        // Only a declaration's own leading literal supplies metadata. A
        // string expression under if/try cannot become its docstring.
        for stmt in suite.into_iter().skip(usize::from(documented)) {
            if self.ssa.current.is_none() {
                break;
            }
            self.stmt(stmt);
        }
    }

    fn import(&mut self, absolute: &str, at: Span) -> (Value, Value) {
        let mut parts = absolute
            .match_indices('.')
            .map(|(i, _)| &absolute[..i])
            .chain([absolute]);
        let root = self.intern(parts.next().unwrap());
        let first = self.ssa.emit(Op::Import(root), &[], at);
        let mut last = first;
        for part in parts {
            let key = self.intern(part);
            last = self.ssa.emit(Op::Import(key), &[], at);
        }
        (first, last)
    }

    fn stmt(&mut self, stmt: ast::Stmt<'ast>) {
        let at = span(stmt);
        match stmt.classify() {
            S::Expr(expr) => {
                self.expression(expr.value(), false);
            }
            S::Pass(_) | S::Global(_) | S::Nonlocal(_) => (),
            S::Delete(d) => {
                for target in d.targets() {
                    self.delete(target);
                }
            }
            S::Return(ret) => {
                let value = match ret.value() {
                    Some(expr) => self.expr(expr),
                    None => self.ssa.emit(Op::None, &[], at),
                };
                self.transfer(Exit::Return, Some(value), at);
            }
            S::Assign(assign) => {
                let value = self.expr(assign.value());
                for target in assign.targets() {
                    self.store(target, value);
                }
            }
            S::AnnAssign(assign) => {
                if let Some(expr) = assign.value() {
                    let value = self.expr(expr);
                    self.store(assign.target(), value);
                }
            }
            S::AugAssign(a) => {
                let Some(place) = self.address(a.target()) else {
                    self.unsupported(at, "augmented target");
                    return;
                };
                let read = span(a.target());
                let old = match place {
                    Place::Name(n) => self.load(n, read),
                    Place::Field(obj, n) => self.ssa.emit(Op::Get(n), &[obj], read),
                    Place::Index(obj, idx) => self.ssa.emit(Op::Index, &[obj, idx], read),
                };
                let rhs = self.expr(a.value());
                let updated = self.ssa.emit(Op::Augment(binary(a.op())), &[old, rhs], at);
                self.put(place, updated, read);
            }
            S::If(test) => self.conditional(test),
            S::For(for_) if !for_.is_async() => {
                let iterable = self.expr(for_.iter());
                let (header, exhausted) = self.begin_for(iterable, for_.target(), at);
                self.loop_body(header, for_.body(), exhausted, for_.orelse(), at);
            }
            S::While(w) => {
                let head = self.ssa.block();
                self.ssa.jump(head, &[], at);
                self.ssa.enter(head);
                let body = self.ssa.block();
                let done = self.ssa.block();
                self.condition(w.test(), body, done);
                self.ssa.enter(body);
                self.loop_body(head, w.body(), done, w.orelse(), at);
            }
            S::Continue(_) if !self.loops.is_empty() => self.transfer(Exit::Continue, None, at),
            S::Break(_) if !self.loops.is_empty() => self.transfer(Exit::Break, None, at),
            S::ImportFrom(import) => {
                let db = self.unit.db;
                let Ok(name) = ModuleName::from_source_import(db, self.unit.origin, import) else {
                    self.unsupported(at, "unresolved relative import");
                    return;
                };
                if name.as_str() == "__future__" {
                    return;
                }
                let (_, value) = self.import(name.as_str(), at);
                // Python processes the from-list before copying any aliases.
                for alias in import.names() {
                    let candidate = format!("{name}.{}", alias.name().as_str());
                    if let Some(child) = self.unit.ir.names.find(&candidate)
                        && (self.unit.ir.modules.contains_key(&child)
                            || self.unit.ir.deferred.contains(&child))
                    {
                        self.ssa.emit(Op::ImportChild(child), &[], span(alias));
                    }
                }
                for alias in import.names() {
                    if alias.name().as_str() == "*" {
                        self.ssa.emit(Op::ImportAll, &[value], span(alias));
                        continue;
                    }
                    let member = self.intern(alias.name().as_str());
                    let projected = self.ssa.emit(Op::From(member), &[value], span(alias));
                    self.bind(
                        alias.asname().unwrap_or(alias.name()).as_str(),
                        projected,
                        span(alias),
                    );
                }
            }
            S::Import(import) => {
                for alias in import.names() {
                    let module = alias.name().as_str();
                    let (root, leaf) = self.import(module, span(alias));
                    if let Some(name) = alias.asname() {
                        self.bind(name.as_str(), leaf, span(alias));
                    } else {
                        self.bind(module.split('.').next().unwrap(), root, span(alias));
                    }
                }
            }
            S::FunctionDef(f) => {
                let (_, v) = self.callable(f);
                self.bind(f.name().as_str(), v, at);
            }
            S::ClassDef(c) => self.class(c),
            S::With(w) if !w.is_async() => self.context(w, 0),
            S::Try(t) if !t.handlers().iter().any(|h| h.is_star()) => self.protected(t),
            S::Assert(a) => self.assertion(a),
            S::Raise(r) if r.cause().is_none() => self.raise(r),
            _ => {
                self.unsupported_node(stmt, "statement");
            }
        }
    }

    fn conditional(&mut self, stmt: ast::StmtIf<'ast>) {
        let at = span(stmt);
        let mut join = None;
        let clauses = std::iter::once((Some(stmt.test()), stmt.body())).chain(
            stmt.elif_else_clauses()
                .iter()
                .map(|c| (c.test(), c.body())),
        );
        for (test, suite) in clauses {
            let Some(test) = test else {
                self.suite(suite);
                break;
            };
            let yes = self.ssa.block();
            let no = self.ssa.block();
            self.condition(test, yes, no);
            self.ssa.enter(yes);
            self.suite(suite);
            if self.ssa.current.is_some() {
                let target = *join.get_or_insert_with(|| self.ssa.block());
                self.ssa.jump(target, &[], at);
            }
            self.ssa.enter(no);
        }
        if let Some(join) = join {
            if self.ssa.current.is_some() {
                self.ssa.jump(join, &[], at);
            }
            self.ssa.enter(join);
        }
    }

    fn loop_body(
        &mut self,
        head: BlockId,
        body: ast::Suite<'ast>,
        exhausted: BlockId,
        otherwise: ast::Suite<'ast>,
        at: Span,
    ) {
        self.loops.push((head, None));
        self.suite(body);
        if self.ssa.current.is_some() {
            self.ssa.jump(head, &[], at);
        }
        let (_, exit) = self.loops.pop().unwrap();
        self.ssa.enter(exhausted);
        self.suite(otherwise);
        if let Some(after) = exit {
            if self.ssa.current.is_some() {
                self.ssa.jump(after, &[], at);
            }
            self.ssa.enter(after);
        }
    }

    fn class(&mut self, c: ast::StmtClassDef<'ast>) {
        let at = span(c);
        let name = self.intern(c.name().as_str());
        let Some((scope, qualname)) = self
            .unit
            .index
            .try_node_scope(super::NodeWithScopeRef::Class(c))
            .and_then(|scope| self.unit.qualified(scope).map(|n| (scope, n)))
        else {
            self.unsupported(at, "missing class scope");
            return;
        };
        let mut bindings = vec![];
        let decorators: Vec<_> = c
            .decorator_list()
            .iter()
            .map(|d| self.expr(d.expression()))
            .collect();
        if let Some(args) = c.arguments() {
            if !args.keywords().is_empty() {
                self.unsupported(at, "class keywords");
            }
            for base in args.args() {
                bindings.push(self.expr(base));
            }
        }
        let base_count = bindings.len();
        let mut ns = super::Namespace {
            scope,
            bindings: Default::default(),
            members: vec![],
        };
        for (symbol, mut route) in self.unit.index.runtime_bindings(scope) {
            let spelling = symbol.name().as_str();
            let key = self.intern(spelling);
            // The implicit class namespace exists before the first
            // statement, even if it is never materialized as a dict.
            let initial = match spelling {
                "__module__" if !symbol.has_scope_declaration() => {
                    Some(Op::Str(self.unit.module_name))
                }
                "__qualname__" if !symbol.has_scope_declaration() => Some(Op::Str(qualname)),
                _ => None,
            };
            if initial.is_some() {
                route = super::RuntimeBinding::ClassLocal;
            }
            ns.bindings.insert(key, (route, false));
            if route == super::RuntimeBinding::ClassLocal {
                let empty = self.ssa.emit(initial.unwrap_or(Op::Unbound(key)), &[], at);
                self.ssa.put(ns.slot(key), empty);
            }
        }
        let outer = self.namespace.replace(ns);
        self.suite(c.body());
        let ns = std::mem::replace(&mut self.namespace, outer).unwrap();
        if self.ssa.current.is_none() {
            return;
        }
        for &member in &ns.members {
            bindings.push(self.ssa.read(ns.slot(member), at));
        }
        let members = ns.members;
        let id = Class::at(self.unit.ir.classes.len());
        self.unit.ir.classes.push(ClassDef {
            file: self.unit.file,
            native: None,
            name,
            qualname,
            base_count,
            members,
        });
        let mut v = self.ssa.emit(Op::Class(id), &bindings, at);
        for d in decorators.into_iter().rev() {
            v = self.ssa.emit(Op::Call, &[d, v], at);
        }
        self.bind(c.name().as_str(), v, at);
    }

    pub(super) fn begin_for(
        &mut self,
        iterable: Value,
        target: Expr<'ast>,
        at: Span,
    ) -> (BlockId, BlockId) {
        let iter = self.ssa.emit(Op::Iter, &[iterable], at);
        self.begin_cursor(iter, target, at)
    }

    pub(super) fn begin_cursor(
        &mut self,
        iter: Value,
        target: Expr<'ast>,
        at: Span,
    ) -> (BlockId, BlockId) {
        let header = self.ssa.block();
        self.ssa.jump(header, &[], at);
        self.ssa.enter(header);
        let step = self.ssa.emit(Op::Advance, &[iter], at);
        let ready = self.ssa.emit(Op::Ready, &[step], at);
        let body = self.ssa.block();
        let exhausted = self.ssa.block();
        self.ssa.branch(ready, body, exhausted, at);
        self.ssa.enter(body);
        let item = self.ssa.emit(Op::Item, &[step], span(target));
        self.store(target, item);
        (header, exhausted)
    }
}
