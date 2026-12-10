//! Runtime assignment flags for locals whose stores may not execute or may raise.

use super::*;
use ruff_python_ast::visitor::{Visitor, walk_except_handler, walk_expr, walk_stmt};

fn nullable_return(checker: &Checker<'_>, rhs: &ast::Expr) -> Option<Type> {
    let call = rhs.as_call_expr()?;
    let crate::modules::Binding::Definition(id) = checker.resolve(&call.func)? else {
        return None;
    };
    let ty = checker.functions.get(&id)?.returns;
    checker.types.payload(ty).map(|_| ty)
}

/// A plain-store cache must not remove the runtime flags required by conditional
/// loop stores. Nested function and class bodies belong to another scope.
fn contains_loop(statements: &[ast::Stmt]) -> bool {
    #[derive(Default)]
    struct Scan(bool);
    impl<'a> Visitor<'a> for Scan {
        fn visit_stmt(&mut self, stmt: &'a ast::Stmt) {
            match stmt {
                ast::Stmt::For(_) | ast::Stmt::While(_) => self.0 = true,
                ast::Stmt::FunctionDef(_) | ast::Stmt::ClassDef(_) => {}
                _ if !self.0 => walk_stmt(self, stmt),
                _ => {}
            }
        }

        fn visit_expr(&mut self, _expr: &'a ast::Expr) {}
    }
    let mut scan = Scan::default();
    scan.visit_body(statements);
    scan.0
}

/// Names that only plain assignment statements bind and that some read may reach
/// before any of them ran. The walk is in source order and joins branches; the
/// checker's own flow still decides at each read, so this only chooses which
/// names carry a bound flag.
fn maybe_unbound(function: &ast::StmtFunctionDef) -> HashSet<String> {
    #[derive(Default)]
    struct Flow<'a> {
        bound: HashSet<&'a str>,
        unbound: HashSet<&'a str>,
        plain: HashSet<&'a str>,
        other: HashSet<&'a str>,
        patterns: HashSet<String>,
    }
    fn names<'a>(target: &'a ast::Expr, found: &mut Vec<&'a str>) {
        match target {
            ast::Expr::Name(name) => found.push(name.id.as_str()),
            ast::Expr::Tuple(ast::ExprTuple { elts, .. })
            | ast::Expr::List(ast::ExprList { elts, .. }) => {
                elts.iter().for_each(|member| names(member, found));
            }
            ast::Expr::Starred(starred) => names(&starred.value, found),
            _ => {}
        }
    }
    impl<'a> Visitor<'a> for Flow<'a> {
        fn visit_expr(&mut self, expression: &'a ast::Expr) {
            match expression {
                ast::Expr::Name(name) if name.ctx == ast::ExprContext::Load => {
                    if !self.bound.contains(name.id.as_str()) {
                        self.unbound.insert(name.id.as_str());
                    }
                }
                ast::Expr::Named(named) => {
                    self.visit_expr(&named.value);
                    self.bind_other(&named.target);
                }
                // A lambda body runs later, and a comprehension binds its own names.
                ast::Expr::Lambda(_) => {}
                ast::Expr::ListComp(_)
                | ast::Expr::SetComp(_)
                | ast::Expr::DictComp(_)
                | ast::Expr::Generator(_) => {
                    let generators: &[ast::Comprehension] = match expression {
                        ast::Expr::ListComp(comprehension) => &comprehension.generators,
                        ast::Expr::SetComp(comprehension) => &comprehension.generators,
                        ast::Expr::DictComp(comprehension) => &comprehension.generators,
                        ast::Expr::Generator(comprehension) => &comprehension.generators,
                        _ => &[],
                    };
                    let mut own = Vec::new();
                    for generator in generators {
                        names(&generator.target, &mut own);
                    }
                    own.retain(|name| self.bound.insert(name));
                    walk_expr(self, expression);
                    for name in own {
                        self.bound.remove(name);
                    }
                }
                _ => walk_expr(self, expression),
            }
        }

        fn visit_stmt(&mut self, statement: &'a ast::Stmt) {
            self.statement(statement);
        }
    }
    impl<'a> Flow<'a> {
        fn bind_other(&mut self, target: &'a ast::Expr) {
            let mut found = Vec::new();
            names(target, &mut found);
            self.other.extend(found.iter().copied());
            self.bound.extend(found);
        }

        /// Whether control reaches the end of the suite.
        fn suite(&mut self, body: &'a [ast::Stmt]) -> bool {
            body.iter().all(|statement| self.statement(statement))
        }

        /// Walk the arms from the same start and keep what every arm that ends binds.
        fn arms(&mut self, arms: impl IntoIterator<Item = &'a [ast::Stmt]>, open: bool) -> bool {
            let start = self.bound.clone();
            let mut joined: Option<HashSet<&'a str>> = open.then(|| start.clone());
            for arm in arms {
                self.bound = start.clone();
                if self.suite(arm) {
                    joined = Some(match joined {
                        Some(prior) => prior.intersection(&self.bound).copied().collect(),
                        None => self.bound.clone(),
                    });
                }
            }
            match joined {
                Some(bound) => {
                    self.bound = bound;
                    true
                }
                None => false,
            }
        }

        /// Whether control reaches the next statement.
        fn statement(&mut self, statement: &'a ast::Stmt) -> bool {
            match statement {
                ast::Stmt::Assign(assign) => {
                    self.visit_expr(&assign.value);
                    if let [ast::Expr::Name(name)] = assign.targets.as_slice() {
                        self.plain.insert(name.id.as_str());
                        self.bound.insert(name.id.as_str());
                    } else {
                        for target in &assign.targets {
                            self.visit_expr(target);
                            self.bind_other(target);
                        }
                    }
                }
                ast::Stmt::AnnAssign(assign) => {
                    if let Some(value) = &assign.value {
                        self.visit_expr(value);
                        if let ast::Expr::Name(name) = &*assign.target {
                            self.plain.insert(name.id.as_str());
                            self.bound.insert(name.id.as_str());
                        } else {
                            self.visit_expr(&assign.target);
                        }
                    }
                }
                ast::Stmt::AugAssign(assign) => {
                    if let ast::Expr::Name(name) = &*assign.target {
                        if !self.bound.contains(name.id.as_str()) {
                            self.unbound.insert(name.id.as_str());
                        }
                    } else {
                        self.visit_expr(&assign.target);
                    }
                    self.visit_expr(&assign.value);
                    self.bind_other(&assign.target);
                }
                ast::Stmt::Return(_) | ast::Stmt::Raise(_) => {
                    walk_stmt(self, statement);
                    return false;
                }
                ast::Stmt::Break(_) | ast::Stmt::Continue(_) => return false,
                ast::Stmt::If(branch) => {
                    self.visit_expr(&branch.test);
                    let mut arms = vec![&*branch.body];
                    let mut open = true;
                    let start = self.bound.clone();
                    for clause in &branch.elif_else_clauses {
                        match &clause.test {
                            Some(test) => self.visit_expr(test),
                            None => open = false,
                        }
                        arms.push(&clause.body);
                    }
                    self.bound = start;
                    return self.arms(arms, open);
                }
                ast::Stmt::For(repeat) => {
                    self.visit_expr(&repeat.iter);
                    let start = self.bound.clone();
                    self.visit_expr(&repeat.target);
                    self.bind_other(&repeat.target);
                    self.suite(&repeat.body);
                    // The body may not have run.
                    self.bound = start;
                    self.arms([&*repeat.orelse], true);
                }
                ast::Stmt::While(repeat) => {
                    self.visit_expr(&repeat.test);
                    self.arms([&*repeat.body, &*repeat.orelse], true);
                }
                ast::Stmt::Try(attempt) => {
                    let start = self.bound.clone();
                    let mut ends = Vec::new();
                    if self.suite(&attempt.body) && self.suite(&attempt.orelse) {
                        ends.push(self.bound.clone());
                    }
                    for handler in &attempt.handlers {
                        let ast::ExceptHandler::ExceptHandler(handler) = handler;
                        // Any part of the body may have been skipped.
                        self.bound = start.clone();
                        if let Some(class) = &handler.type_ {
                            self.visit_expr(class);
                        }
                        if let Some(name) = &handler.name {
                            self.other.insert(name.as_str());
                            self.bound.insert(name.as_str());
                        }
                        if self.suite(&handler.body) {
                            ends.push(self.bound.clone());
                        }
                    }
                    self.bound = start.clone();
                    let finished = self.suite(&attempt.finalbody);
                    let last: HashSet<&'a str> =
                        self.bound.difference(&start).copied().collect();
                    let Some(joined) = ends.into_iter().reduce(|joined, end| {
                        joined.intersection(&end).copied().collect()
                    }) else {
                        return false;
                    };
                    self.bound = joined.union(&last).copied().collect();
                    return finished;
                }
                ast::Stmt::With(with) => {
                    for item in &with.items {
                        self.visit_expr(&item.context_expr);
                        if let Some(target) = &item.optional_vars {
                            self.visit_expr(target);
                            self.bind_other(target);
                        }
                    }
                    return self.suite(&with.body);
                }
                ast::Stmt::Match(matched) => {
                    // Patterns bind names this walk does not follow.
                    self.patterns
                        .extend(narrowing::assigned_names(std::slice::from_ref(statement)));
                    self.visit_expr(&matched.subject);
                    let start = self.bound.clone();
                    for case in &matched.cases {
                        self.bound = start.clone();
                        self.suite(&case.body);
                    }
                    self.bound = start;
                }
                ast::Stmt::FunctionDef(definition) => {
                    self.other.insert(definition.name.as_str());
                    self.bound.insert(definition.name.as_str());
                }
                ast::Stmt::ClassDef(definition) => {
                    self.other.insert(definition.name.as_str());
                    self.bound.insert(definition.name.as_str());
                }
                ast::Stmt::Import(import) => {
                    for alias in &import.names {
                        let name = alias.asname.as_ref().map_or_else(
                            || alias.name.as_str().split('.').next().unwrap_or_default(),
                            |name| name.as_str(),
                        );
                        self.other.insert(name);
                        self.bound.insert(name);
                    }
                }
                ast::Stmt::ImportFrom(import) => {
                    for alias in &import.names {
                        let name = alias.asname.as_ref().unwrap_or(&alias.name).as_str();
                        self.other.insert(name);
                        self.bound.insert(name);
                    }
                }
                ast::Stmt::Delete(delete) => {
                    for target in &delete.targets {
                        if let ast::Expr::Name(name) = target {
                            self.other.insert(name.id.as_str());
                            self.bound.remove(name.id.as_str());
                        } else {
                            self.visit_expr(target);
                        }
                    }
                }
                ast::Stmt::Global(ast::StmtGlobal { names, .. })
                | ast::Stmt::Nonlocal(ast::StmtNonlocal { names, .. }) => {
                    self.other.extend(names.iter().map(|name| name.as_str()));
                }
                _ => walk_stmt(self, statement),
            }
            true
        }
    }
    let mut flow = Flow::default();
    for parameter in function.parameters.iter() {
        flow.bound.insert(parameter.name().as_str());
    }
    flow.suite(&function.body);
    flow.unbound
        .into_iter()
        .filter(|name| {
            flow.plain.contains(name) && !flow.other.contains(name) && !flow.patterns.contains(*name)
        })
        .map(str::to_owned)
        .collect()
}

/// Collect guarded local stores and the optional layouts needed by earlier assignments.
pub(super) fn local_assignments(
    checker: &Checker<'_>,
    statements: &[ast::Stmt],
    function: Option<&ast::StmtFunctionDef>,
) -> (HashSet<String>, HashMap<String, Type>) {
    // `--strict` keeps the refusal of a read that an assignment may not have reached.
    let unbound = match function {
        Some(function) if !checker.graph.strict() && !checker.interactive_names => {
            maybe_unbound(function)
        }
        _ => HashSet::new(),
    };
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
        if plain.is_some() && !contains_loop(statements) && unbound.is_empty() {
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
        unbound: HashSet<String>,
    }
    impl<'a> Visitor<'a> for Scan<'_, '_> {
        fn visit_stmt(&mut self, stmt: &'a ast::Stmt) {
            match stmt {
                ast::Stmt::Assign(s) if matches!(s.targets.as_slice(), [ast::Expr::Name(_)]) => {
                    let name = &s.targets[0].as_name_expr().unwrap().id;
                    if let Some(ty) = nullable_return(self.checker, &s.value) {
                        self.nullable.insert(name.to_string(), ty);
                    }
                    if !self.inside_match
                        && (self.inside_loop
                            || (self.checker.interactive_names && self.inside)
                            || self.unbound.contains(name.as_str())
                            || self.checker.mapping_class_import(name.as_str()))
                    {
                        self.guarded.insert(name.to_string());
                    }
                    self.visit_expr(&s.value);
                }
                _ if self.inside_match => {
                    if !matches!(stmt, ast::Stmt::ClassDef(_) | ast::Stmt::FunctionDef(_)) {
                        walk_stmt(self, stmt);
                    }
                }
                ast::Stmt::AnnAssign(s)
                    if s.target.as_name_expr().is_some() && s.value.is_some() =>
                {
                    let name = &s.target.as_name_expr().unwrap().id;
                    if self.inside
                        || self.inside_loop
                        || self.unbound.contains(name.as_str())
                        || self.checker.mapping_class_import(name.as_str())
                    {
                        self.guarded.insert(name.to_string());
                    }
                    self.visit_expr(s.value.as_deref().unwrap());
                }
                ast::Stmt::Try(s) => {
                    let before = self.inside;
                    self.inside |= !s.handlers.is_empty();
                    self.visit_body(&s.body);
                    self.inside = before;
                    for handler in &s.handlers {
                        self.visit_except_handler(handler);
                    }
                    self.visit_body(&s.orelse);
                    self.visit_body(&s.finalbody);
                }
                ast::Stmt::For(_) | ast::Stmt::While(_) => {
                    let before = self.inside_loop;
                    self.inside_loop = true;
                    walk_stmt(self, stmt);
                    self.inside_loop = before;
                }
                ast::Stmt::FunctionDef(f) => {
                    self.other.insert(f.name.to_string());
                }
                ast::Stmt::ClassDef(c) => {
                    self.other.insert(c.name.to_string());
                }
                ast::Stmt::Match(matched) => {
                    self.other
                        .extend(narrowing::assigned_names(std::slice::from_ref(stmt)));
                    // Matches exclude their writes from the guarded locals. Their
                    // assignments can still reserve an optional layout for an earlier store.
                    self.inside_match = true;
                    for case in &matched.cases {
                        self.visit_body(&case.body);
                    }
                    self.inside_match = false;
                }
                _ => walk_stmt(self, stmt),
            }
        }

        fn visit_expr(&mut self, expr: &'a ast::Expr) {
            if self.inside_match {
                return;
            }
            if let ast::Expr::Name(n) = expr
                && n.ctx != ast::ExprContext::Load
            {
                self.other.insert(n.id.to_string());
            }
            walk_expr(self, expr);
        }

        fn visit_except_handler(&mut self, handler: &'a ast::ExceptHandler) {
            let ast::ExceptHandler::ExceptHandler(h) = handler;
            if !self.inside_match
                && let Some(name) = &h.name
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
        unbound,
    };
    scan.visit_body(statements);
    scan.guarded.retain(|n| !scan.other.contains(n));
    (scan.guarded, scan.nullable)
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

/// The flag is set after the RHS and store succeed; a failure leaves the previous
/// binding untouched. In particular, an assigned Python None is not an unbound local.
pub(super) fn assigned(target: &ast::Stmt) -> Option<&str> {
    match target {
        ast::Stmt::Assign(s) => match s.targets.as_slice() {
            [ast::Expr::Name(n)] => Some(n.id.as_str()),
            _ => None,
        },
        ast::Stmt::AnnAssign(s) if s.value.is_some() => {
            s.target.as_name_expr().map(|n| n.id.as_str())
        }
        _ => None,
    }
}

/// Removes the writes of assignment flags that no checked read uses. Loop stores get
/// their flags before the body is lowered, but most of their reads turn out to be
/// definitely assigned. A dead flag write would sit between the statements of a loop
/// body and hide its shape from the loop passes.
pub(super) fn drop_unread_flags(body: &mut Vec<Statement>, flags: &HashSet<usize>) {
    let mut read = HashSet::new();
    crate::ir::walk_expressions(body, &mut |expression| {
        if let ExprKind::Local(slot) = expression.kind
            && flags.contains(&slot)
        {
            read.insert(slot);
        }
    });
    let dead: HashSet<usize> = flags.difference(&read).copied().collect();
    if !dead.is_empty() {
        drop_writes(body, &dead);
    }
}

fn drop_writes(body: &mut Vec<Statement>, dead: &HashSet<usize>) {
    body.retain(|statement| !matches!(statement, Statement::Assign(slot, _) if dead.contains(slot)));
    for statement in body {
        match statement {
            Statement::Scope { body, .. } => drop_writes(body, dead),
            Statement::If(_, yes, no) => {
                drop_writes(yes, dead);
                drop_writes(no, dead);
            }
            Statement::For { body, orelse, .. } | Statement::While(_, body, orelse) => {
                drop_writes(body, dead);
                drop_writes(orelse, dead);
            }
            Statement::Try {
                body,
                handlers,
                orelse,
                finalbody,
            } => {
                drop_writes(body, dead);
                for handler in handlers {
                    drop_writes(&mut handler.body, dead);
                }
                drop_writes(orelse, dead);
                drop_writes(finalbody, dead);
            }
            _ => {}
        }
    }
}

impl Checker<'_> {
    pub(super) fn checked_bound_read(&self, slot: usize, flag: usize, name: &str) -> Expr {
        let value = self.read_local(slot);
        let failure = unbound_failure(
            name,
            if self.interactive_names {
                Missing::Interactive
            } else {
                Missing::Local
            },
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
    body: &[ast::Stmt],
) -> (HashMap<String, Binding>, HashSet<String>) {
    #[derive(Default)]
    struct Bindings {
        names: HashMap<String, Binding>,
        live: HashSet<String>,
        external: HashSet<String>,
        inside: bool,
    }
    impl<'a> Visitor<'a> for Bindings {
        fn visit_stmt(&mut self, stmt: &'a ast::Stmt) {
            match stmt {
                ast::Stmt::FunctionDef(f) => {
                    self.live.insert(f.name.to_string());
                }
                ast::Stmt::ClassDef(c) => {
                    self.live.insert(c.name.to_string());
                }
                ast::Stmt::Global(g) => self
                    .external
                    .extend(g.names.iter().map(ToString::to_string)),
                ast::Stmt::Nonlocal(g) => self
                    .external
                    .extend(g.names.iter().map(ToString::to_string)),
                ast::Stmt::Assert(_) => {
                    self.inside = true;
                    walk_stmt(self, stmt);
                    self.inside = false;
                }
                _ => walk_stmt(self, stmt),
            }
        }
        fn visit_expr(&mut self, expr: &'a ast::Expr) {
            if !self.inside {
                if let ast::Expr::Name(name) = expr
                    && name.ctx != ast::ExprContext::Load
                {
                    self.live.insert(name.id.to_string());
                }
                if !matches!(expr, ast::Expr::Lambda(_)) {
                    walk_expr(self, expr);
                }
                return;
            }
            if let ast::Expr::Lambda(lambda) = expr {
                if let Some(parameters) = &lambda.parameters {
                    self.visit_parameters(parameters);
                }
                return;
            }
            if let ast::Expr::Named(named) = expr
                && let Some(name) = named.target.as_name_expr()
            {
                let hint = match &*named.value {
                    ast::Expr::BooleanLiteral(_) => Type::Bool,
                    ast::Expr::NumberLiteral(n) => match n.value {
                        ast::Number::Int(_) => Type::Int,
                        ast::Number::Float(_) => Type::Float,
                        _ => Type::None,
                    },
                    ast::Expr::StringLiteral(_) => Type::Str,
                    ast::Expr::BytesLiteral(_) => Type::Bytes,
                    _ => Type::None,
                };
                self.names
                    .entry(name.id.to_string())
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
            walk_expr(self, expr);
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
fn unbound_failure(name: &str, missing: Missing) -> Statement {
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
    Statement::raise(Expr {
        ty: Type::Exception,
        kind: ExprKind::Exception {
            kind: exception_kind(kind).unwrap(),
            message: Some(Box::new(Expr {
                ty: Type::Str,
                kind: ExprKind::Str(message),
            })),
        },
    })
}

/// Reuse the ordinary NameError construction for a proven absent module name.
pub(super) fn module_name_failure(name: &str) -> Statement {
    unbound_failure(name, Missing::Interactive)
}

impl Checker<'_> {
    /// Read the first operand of a call, subscription or attribute before any arguments.
    pub(super) fn unbound_assert_root<'a>(&self, expr: &'a ast::Expr) -> Option<&'a str> {
        if self.omitted_assert_locals.is_empty() && self.omitted_assert_free.is_empty() {
            return None;
        }
        let mut root = expr;
        loop {
            root = match root {
                ast::Expr::Name(name) => {
                    let name = name.id.as_str();
                    return ((self.omitted_assert_locals.contains_key(name)
                        || self.omitted_assert_free.contains_key(name))
                        && !self.names.contains_key(name))
                    .then_some(name);
                }
                ast::Expr::Attribute(a) => &a.value,
                ast::Expr::Call(c) => &c.func,
                ast::Expr::Subscript(s) => &s.value,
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
        node: &ast::Expr,
    ) -> Result<Expr, String> {
        let (binding, missing) = if let Some(b) = self.omitted_assert_locals.get(name) {
            (b, Missing::Local)
        } else {
            let b = &self.omitted_assert_free[name];
            if b.may_store {
                return Err(error(
                    self.source,
                    node,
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
                body: vec![unbound_failure(name, missing)],
                value: Box::new(self.local(unreachable_slot)),
                clear: vec![],
            },
        })
    }
}
