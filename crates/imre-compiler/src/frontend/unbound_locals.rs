//! Runtime assignment flags for locals whose stores may not execute or may raise.

use super::*;
use ruff_python_ast::visitor::{Visitor, walk_except_handler, walk_expr, walk_stmt};

fn nullable_return(checker: &Checker<'_>, rhs: ast::Expr<'_>) -> Option<Type> {
    let call = rhs.as_call_expr()?;
    let crate::modules::Binding::Definition(id) = checker.resolve(call.func())? else {
        return None;
    };
    let ty = checker.functions.get(&id)?.returns;
    checker.types.payload(ty).map(|_| ty)
}

/// A plain-store cache must not remove the runtime flags required by conditional
/// loop and protected stores. Stop at nested scopes.
fn contains_guarded_region(statements: ast::Suite<'_>) -> bool {
    #[derive(Default)]
    struct Scan(bool);
    impl<'a> Visitor<'a> for Scan {
        fn visit_stmt(&mut self, stmt: ast::Stmt<'a>) {
            match stmt.classify() {
                ast::StmtKind::Try(t) if !t.handlers().is_empty() => self.0 = true,
                ast::StmtKind::For(_) | ast::StmtKind::While(_) => self.0 = true,
                ast::StmtKind::FunctionDef(_) | ast::StmtKind::ClassDef(_) => {}
                _ if !self.0 => walk_stmt(self, stmt.classify()),
                _ => {}
            }
        }

        fn visit_expr(&mut self, _expr: ast::Expr<'a>) {}
    }
    let mut scan = Scan::default();
    scan.visit_body(statements);
    scan.0
}

/// Collect guarded local stores and the optional layouts needed by earlier assignments.
pub(super) fn local_assignments(
    checker: &Checker<'_>,
    statements: ast::Suite<'_>,
    function: Option<ast::StmtFunctionDef<'_>>,
) -> (HashSet<String>, HashMap<String, Type>) {
    if let Some(function) = function {
        let mut nullable = HashMap::new();
        let plain =
            checker
                .graph
                .session
                .plain_function_stores(checker.module, function, |name, rhs| {
                    if checker.interactive_names || checker.mapping_class_import(name) {
                        return None;
                    }
                    if let Some(ty) = nullable_return(checker, rhs)
                        && nullable
                            .insert(name.to_owned(), ty)
                            .is_some_and(|prior| prior != ty)
                    {
                        // Differing layouts follow the original visitor's assignment order.
                        return None;
                    }
                    Some(())
                });
        if plain.is_some() && !contains_guarded_region(statements) {
            return (HashSet::new(), nullable);
        }
    }

    struct Scan<'a, 'b> {
        checker: &'a Checker<'b>,
        inside: bool,
        inside_loop: bool,
        inside_match: bool,
        guarded: HashSet<String>,
        other: HashSet<String>,
        nullable: HashMap<String, Type>,
    }
    impl<'a> Visitor<'a> for Scan<'_, '_> {
        fn visit_stmt(&mut self, stmt: ast::Stmt<'a>) {
            match stmt.classify() {
                ast::StmtKind::Assign(s)
                    if matches!(
                        s.targets()
                            .as_array()
                            .map(|nodes| nodes.map(|node| node.classify())),
                        Some([ast::ExprKind::Name(_)])
                    ) =>
                {
                    let name = &s.targets().at(0).as_name_expr().unwrap().id();
                    if let Some(ty) = nullable_return(self.checker, s.value()) {
                        self.nullable.insert(name.to_string(), ty);
                    }
                    if !self.inside_match
                        && (self.inside_loop
                            // A handler can run before a plain local store.
                            // Share the checked read used for annotated stores.
                            || self.inside
                            || self.checker.mapping_class_import(name))
                    {
                        self.guarded.insert(name.to_string());
                    }
                    self.visit_expr(s.value());
                }
                _ if self.inside_match => {
                    if !matches!(
                        stmt.classify(),
                        ast::StmtKind::ClassDef(_) | ast::StmtKind::FunctionDef(_)
                    ) {
                        walk_stmt(self, stmt.classify());
                    }
                }
                ast::StmtKind::AnnAssign(s)
                    if s.target().as_name_expr().is_some() && s.value().is_some() =>
                {
                    let name = &s.target().as_name_expr().unwrap().id();
                    if self.inside || self.inside_loop || self.checker.mapping_class_import(name) {
                        self.guarded.insert(name.to_string());
                    }
                    self.visit_expr(s.value().unwrap());
                }
                ast::StmtKind::Try(s) => {
                    let before = self.inside;
                    self.inside |= !s.handlers().is_empty();
                    self.visit_body(s.body());
                    self.inside = before;
                    for handler in s.handlers() {
                        self.visit_except_handler(handler);
                    }
                    self.visit_body(s.orelse());
                    self.visit_body(s.finalbody());
                }
                ast::StmtKind::For(s) if !s.is_async() && s.target().is_name_expr() => {
                    // A successful pull binds the target. An empty iterable
                    // leaves a previous binding (if any) untouched.
                    let name = &s.target().as_name_expr().unwrap().id();
                    self.guarded.insert(name.to_string());
                    self.visit_expr(s.iter());
                    let before = self.inside_loop;
                    self.inside_loop = true;
                    self.visit_body(s.body());
                    // A break (including from finally) bypasses else. A
                    // local first assigned there also needs a presence flag.
                    self.visit_body(s.orelse());
                    self.inside_loop = before;
                }
                ast::StmtKind::For(_) | ast::StmtKind::While(_) => {
                    let before = self.inside_loop;
                    self.inside_loop = true;
                    walk_stmt(self, stmt.classify());
                    self.inside_loop = before;
                }
                ast::StmtKind::FunctionDef(f) => {
                    self.other.insert(f.name().to_string());
                }
                ast::StmtKind::ClassDef(c) => {
                    self.other.insert(c.name().to_string());
                }
                ast::StmtKind::Match(matched) => {
                    self.other.extend(narrowing::assigned_in(stmt));
                    // Matches exclude their writes from the guarded locals. Their
                    // assignments can still reserve an optional layout for an earlier store.
                    self.inside_match = true;
                    for case in matched.cases() {
                        self.visit_body(case.body());
                    }
                    self.inside_match = false;
                }
                _ => walk_stmt(self, stmt.classify()),
            }
        }

        fn visit_expr(&mut self, expr: ast::Expr<'a>) {
            if self.inside_match {
                return;
            }
            if let ast::ExprKind::Name(n) = expr.classify()
                && n.ctx() != ast::ExprContext::Load
            {
                self.other.insert(n.id().to_string());
            }
            walk_expr(self, expr.classify());
        }

        fn visit_except_handler(&mut self, handler: ast::ExceptHandler<'a>) {
            let h = handler;
            if !self.inside_match
                && let Some(name) = &h.name()
            {
                self.other.insert(name.to_string());
            }
            walk_except_handler(self, handler);
        }
    }
    let mut scan = Scan {
        checker,
        inside: false,
        inside_loop: false,
        inside_match: false,
        guarded: HashSet::new(),
        other: HashSet::new(),
        nullable: HashMap::new(),
    };
    scan.visit_body(statements);
    scan.guarded.retain(|n| !scan.other.contains(n));
    (scan.guarded, scan.nullable)
}

/// The scan guards possible stores before definite assignment is known.
/// When every use is proven bound, the extra writes obscure loop patterns.
/// These private flags are only read as locals by `checked_bound_read`.
pub(super) fn remove_unread_flags(body: &mut Vec<Statement>, flags: &HashMap<String, usize>) {
    if flags.is_empty() {
        return;
    }
    let mut unread: HashSet<_> = flags.values().copied().collect();
    ir::walk_expressions(body, &mut |expr| {
        if let ExprKind::Local(slot) = expr.kind {
            unread.remove(&slot);
        }
    });
    if unread.is_empty() {
        return;
    }
    let keep = |stmt: &Statement| {
        !matches!(stmt, Statement::Assign(slot, expr)
            if unread.contains(slot) && matches!(expr.kind, ExprKind::Bool(true)))
    };
    body.retain(keep);
    ir::rewrite_statements(body, &mut |stmt| {
        ir::statement_children_mut(stmt, |child| {
            if let ir::ChildMut::Suite(body) = child {
                body.retain(keep);
            }
        });
    });
}

/// The flag is set after the RHS and store succeed; a failure leaves the previous
/// binding untouched. In particular, an assigned Python None is not an unbound local.
pub(super) fn assigned(target: ast::Stmt<'_>) -> Option<&str> {
    match target.classify() {
        ast::StmtKind::Assign(s) => match s.targets() {
            items0
                if let Some([ast::ExprKind::Name(n)]) = items0
                    .as_array()
                    .map(|nodes| nodes.map(|node| node.classify())) =>
            {
                Some(n.id())
            }
            _ => None,
        },
        ast::StmtKind::AnnAssign(s) if s.value().is_some() => {
            s.target().as_name_expr().map(|n| n.id())
        }
        _ => None,
    }
}

impl Checker<'_> {
    pub(super) fn checked_bound_read(
        &self,
        slot: usize,
        flag: usize,
        name: &str,
        origin: ir::FixedOrigin,
    ) -> Expr {
        let value = self.read_local(slot);
        let failure = unbound_failure(
            name,
            if self.interactive_names {
                Missing::Interactive
            } else {
                Missing::Local
            },
            Some(origin),
        );
        Expr {
            ty: value.ty,
            kind: ExprKind::Scope {
                body: vec![Statement::If(self.local(flag), vec![], vec![failure])],
                value: Box::new(value),
                clear: vec![],
            },
        }
    }
}

#[derive(Copy, Clone)]
pub(super) struct Binding {
    hint: Type,
    may_store: bool,
}

/// Assignment expressions in omitted assertions still bind in the enclosing function.
/// A comprehension binds a walrus target there too; a lambda body has its own scope.
pub(super) fn omitted_assert_bindings(
    body: ast::Suite<'_>,
) -> (HashMap<String, Binding>, HashSet<String>) {
    #[derive(Default)]
    struct Bindings {
        names: HashMap<String, Binding>,
        live: HashSet<String>,
        external: HashSet<String>,
        inside: bool,
    }
    impl<'a> Visitor<'a> for Bindings {
        fn visit_stmt(&mut self, stmt: ast::Stmt<'a>) {
            match stmt.classify() {
                ast::StmtKind::FunctionDef(f) => {
                    self.live.insert(f.name().to_string());
                }
                ast::StmtKind::ClassDef(c) => {
                    self.live.insert(c.name().to_string());
                }
                ast::StmtKind::Global(g) => self
                    .external
                    .extend(g.names().iter().map(|node| node.to_string())),
                ast::StmtKind::Nonlocal(g) => self
                    .external
                    .extend(g.names().iter().map(|node| node.to_string())),
                ast::StmtKind::Assert(_) => {
                    self.inside = true;
                    walk_stmt(self, stmt.classify());
                    self.inside = false;
                }
                _ => walk_stmt(self, stmt.classify()),
            }
        }
        fn visit_expr(&mut self, expr: ast::Expr<'a>) {
            if !self.inside {
                if let ast::ExprKind::Name(name) = expr.classify()
                    && name.ctx() != ast::ExprContext::Load
                {
                    self.live.insert(name.id().to_string());
                }
                if !matches!(expr.classify(), ast::ExprKind::Lambda(_)) {
                    walk_expr(self, expr.classify());
                }
                return;
            }
            if let ast::ExprKind::Lambda(lambda) = expr.classify() {
                if let Some(parameters) = &lambda.parameters() {
                    self.visit_parameters(*parameters);
                }
                return;
            }
            if let ast::ExprKind::Named(named) = expr.classify()
                && let Some(name) = named.target().as_name_expr()
            {
                let hint = match named.value().classify() {
                    ast::ExprKind::BooleanLiteral(_) => Type::Bool,
                    ast::ExprKind::NumberLiteral(n) => match n.value() {
                        ast::Number::Int(_) => Type::Int,
                        ast::Number::Float(_) => Type::Float,
                        _ => Type::None,
                    },
                    ast::ExprKind::StringLiteral(_) => Type::Str,
                    ast::ExprKind::BytesLiteral(_) => Type::Bytes,
                    _ => Type::None,
                };
                self.names
                    .entry(name.id().to_string())
                    .and_modify(|b| {
                        if b.hint != hint {
                            b.hint = Type::None;
                        }
                    })
                    .or_insert(Binding {
                        hint,
                        may_store: false,
                    });
            }
            walk_expr(self, expr.classify());
        }
    }
    let mut scan = Bindings::default();
    scan.visit_body(body);
    scan.names.retain(|name, b| {
        b.may_store = scan.live.contains(name);
        !scan.external.contains(name)
    });
    (scan.names, scan.live)
}

enum Missing {
    Local,
    Interactive,
    Free,
}
fn unbound_failure(name: &str, missing: Missing, origin: Option<ir::FixedOrigin>) -> Statement {
    let (kind, message) = match missing {
        Missing::Interactive => ("NameError", format!("name '{name}' is not defined")),
        Missing::Local => (
            "UnboundLocalError",
            format!(
                "cannot access local variable '{name}' where it is not associated with a value"
            ),
        ),
        Missing::Free => (
            "NameError",
            format!(
                "cannot access free variable '{name}' where it is not associated with a value in enclosing scope"
            ),
        ),
    };
    Statement::raise_at(
        Expr {
            ty: Type::Exception,
            kind: ExprKind::Exception {
                kind: exception_kind(kind).unwrap(),
                message: Some(Box::new(Expr {
                    ty: Type::Str,
                    kind: ExprKind::Str(message),
                })),
            },
        },
        None,
        origin,
    )
}

/// Reuse the ordinary NameError construction for a proven absent module name.
pub(super) fn module_name_failure(name: &str) -> Statement {
    unbound_failure(name, Missing::Interactive, None)
}

impl Checker<'_> {
    /// A fresh module-level loop temporary is local to the initializer.
    /// Its zero-initialized flag is set at each successful binding, even
    /// when the target occurs in more than one nested loop.
    pub(super) fn module_loop_flag(&mut self, item: ast::StmtFor<'_>) -> Option<usize> {
        if !self.module_scope || item.is_async() {
            return None;
        }
        let name = item.target().as_name_expr()?.id();
        let module = &self.graph.modules[self.module];
        if module.bindings.contains_key(name) || name.starts_with("__") {
            return None;
        }
        let suite = module.parsed.suite();
        let parent = suite
            .partition_point(|s| s.start() <= item.start())
            .checked_sub(1)?;
        let Some(((ast::StmtKind::For(root), ast::StmtKind::Delete(del)), _)) = suite
            .slice(parent..)
            .split_first_chunk()
            .map(|([node0, node1], tail)| ((node0.classify(), node1.classify()), tail))
        else {
            return None;
        };
        if del
            .targets()
            .iter()
            .filter(|t| t.as_name_expr().is_some_and(|n| n.id() == name))
            .count()
            != 1
        {
            return None;
        }
        if let Some(&(site, slot)) = self.module_loop_flags.get(name) {
            return (site == del.range()).then_some(slot);
        }
        if self.names.contains_key(name) {
            return None;
        }
        fn simple_writes(loop_: ast::StmtFor<'_>, name: &str) -> bool {
            !loop_.is_async()
                && loop_.target().is_name_expr()
                && !narrowing::expression_assignments(loop_.iter()).contains(name)
                && loop_
                    .body()
                    .iter()
                    .chain(loop_.orelse())
                    .all(|stmt| match stmt.classify() {
                        ast::StmtKind::For(inner) => simple_writes(inner, name),
                        stmt => {
                            let mut other = false;
                            let deletion =
                                narrowing::visit_statement_assignments(stmt.view(), &mut |n, _| {
                                    other |= n == name;
                                });
                            !other && !deletion
                        }
                    })
        }
        if !simple_writes(root, name) {
            return None;
        }
        let flag = self.hidden(Type::Bool);
        self.module_loop_flags
            .insert(name.to_owned(), (del.range(), flag));
        Some(flag)
    }

    /// Read the first operand of a call, subscription or attribute before any arguments.
    pub(super) fn unbound_assert_root<'a>(&self, expr: ast::Expr<'a>) -> Option<&'a str> {
        if self.omitted_assert_locals.is_empty() && self.omitted_assert_free.is_empty() {
            return None;
        }
        let mut root = expr;
        loop {
            root = match root.classify() {
                ast::ExprKind::Name(name) => {
                    let name = name.id();
                    return ((self.omitted_assert_locals.contains_key(name)
                        || self.omitted_assert_free.contains_key(name))
                        && !self.names.contains_key(name))
                    .then_some(name);
                }
                ast::ExprKind::Attribute(a) => a.value(),
                ast::ExprKind::Call(c) => c.func(),
                ast::ExprKind::Subscript(s) => s.value(),
                _ => return None,
            };
        }
    }

    pub(super) fn unbound_assert_captures(&self) -> HashMap<String, Binding> {
        let mut inherited = self.omitted_assert_free.clone();
        inherited.extend(
            self.omitted_assert_locals
                .iter()
                .map(|(name, b)| (name.clone(), *b)),
        );
        inherited.retain(|name, _| !self.names.contains_key(name));
        inherited
    }
    pub(super) fn omitted_assert_read(
        &mut self,
        name: &str,
        expected: Option<Type>,
        node: ast::Expr<'_>,
    ) -> Result<Expr, String> {
        let (binding, missing) = if let Some(b) = self.omitted_assert_locals.get(name) {
            (b, Missing::Local)
        } else {
            let b = &self.omitted_assert_free[name];
            if b.may_store {
                return Err(error(
                    self.source,
                    &node,
                    "captured local may be initialized after this definition",
                ));
            }
            (b, Missing::Free)
        };
        let ty = expected.unwrap_or(binding.hint);
        let unreachable_slot = self.hidden(ty);
        Ok(Expr {
            ty,
            kind: ExprKind::Scope {
                body: vec![unbound_failure(name, missing, None)],
                value: Box::new(self.local(unreachable_slot)),
                clear: vec![],
            },
        })
    }
}

#[cfg(test)]
mod tests {
    use crate::{CompileOptions, compile};

    #[test]
    fn conditional_loop_store_uses_a_checked_native_read() {
        let llvm = compile(
            "def find(values: list[int]) -> int:\n    for value in values:\n        if value > 0:\n            found = value\n            break\n    return found\n",
            &CompileOptions::default(),
        )
        .unwrap();
        let encoded =
            "cannot access local variable 'found' where it is not associated with a value"
                .bytes()
                .map(|byte| format!("\\{byte:02X}"))
                .collect::<String>();
        assert!(llvm.contains(&encoded));
        assert!(llvm.contains("call void @imre_exception_raise("));
        assert!(!llvm.contains("@imre_dyn_register"));
    }
}
