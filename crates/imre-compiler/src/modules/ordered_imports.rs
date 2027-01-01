//! Preserve the source binding when an import or declaration is folded during initialization.
use super::*;
use ruff_python_ast::visitor::{Visitor, walk_expr, walk_stmt};

fn bound_name(alias: ast::Alias<'_>) -> &str {
    match &alias.asname() {
        Some(name) => name.as_str(),
        None => alias.name().as_str().split('.').next().unwrap(),
    }
}

pub(super) struct Bindings {
    declarations: Vec<HashMap<String, usize>>,
}

impl Bindings {
    pub(super) fn new(modules: &[SourceModule]) -> Self {
        Self {
            declarations: modules
                .iter()
                .map(|module| {
                    let mut names = HashMap::new();
                    for (index, stmt) in module.parsed.syntax().body().iter().enumerate() {
                        let aliases = match stmt.classify() {
                            ast::StmtKind::Import(import) => import.names(),
                            ast::StmtKind::ImportFrom(import) => import.names(),
                            ast::StmtKind::Assign(_)
                                if module.type_guards.binary_search(&index).is_ok()
                                    && let Some(name) = value_name(stmt) =>
                            {
                                names.entry(name.to_owned()).or_insert(index);
                                continue;
                            }
                            _ => continue,
                        };
                        for alias in aliases {
                            names.entry(bound_name(alias).to_owned()).or_insert(index);
                        }
                    }
                    names
                })
                .collect(),
        }
    }
}

impl SourceGraph {
    pub(crate) fn unpublished(&self, caller: ModuleId, read: DefinitionId) -> String {
        let owner = &self.modules[read.module];
        let Some(stmt) = owner.parsed.syntax().body().get(read.statement) else {
            return format!(
                "this statement may use {:?} before the module finishes importing",
                owner.name
            );
        };
        let only_name = |names: ast::NodeList<'_, ast::kind::Alias>| match names {
            items0 if let Some([alias]) = items0.as_array() => format!("{:?}", bound_name(alias)),
            _ => "a name".into(),
        };
        let (name, kind) = match stmt.classify() {
            ast::StmtKind::Import(import) => (only_name(import.names()), "import"),
            ast::StmtKind::ImportFrom(import) => (only_name(import.names()), "import"),
            ast::StmtKind::ClassDef(def) => (format!("{:?}", def.name().as_str()), "definition"),
            ast::StmtKind::FunctionDef(def) => (format!("{:?}", def.name().as_str()), "definition"),
            _ if let Some(name) = value_name(stmt) => {
                return format!(
                    "this statement may read {name:?} before its module assignment runs"
                );
            }
            _ => ("a name".into(), "statement"),
        };
        let prefix = &owner.source[..usize::from(stmt.start())];
        let line = prefix.bytes().filter(|&b| b == b'\n').count() + 1;
        let location = if caller == read.module {
            format!("on line {line}")
        } else {
            format!("at {}:{line}", owner.path.display())
        };
        format!("this statement may use {name} before the {kind} {location} runs")
    }

    /// Folding a name must preserve the statement that made it available.
    pub(crate) fn resolve_read(
        &self,
        module: ModuleId,
        expr: ast::Expr<'_>,
        out: &mut HashSet<DefinitionId>,
    ) {
        self.resolve_with(module, expr, |origin, binding| {
            if let Binding::Definition(def) = binding {
                out.insert(def);
            }
            let Some((module, name)) = origin else { return };
            if let Binding::Module(child) = binding
                && self.is_package_child(module, name, child)
            {
                // The child is published on its parent when it finishes importing,
                // even if __init__.py has yet to re-export it explicitly.
                out.insert(DefinitionId {
                    module: child,
                    statement: self.modules[child].parsed.syntax().body().len(),
                });
            } else if let Some(&statement) = self.ordered_bindings.declarations[module].get(name) {
                out.insert(DefinitionId { module, statement });
            }
        });
    }

    /// Inlined bodies execute in the caller. Outlined bodies have their own read set.
    pub(crate) fn source_reads<'a>(
        &'a self,
        owner: ModuleId,
        outlined: &'a HashSet<TextRange>,
        out: &'a mut HashSet<DefinitionId>,
    ) -> SourceReads<'a> {
        SourceReads {
            graph: self,
            owner,
            initializer: false,
            outlined,
            out,
        }
    }
}

pub(crate) struct SourceReads<'a> {
    graph: &'a SourceGraph,
    owner: ModuleId,
    initializer: bool,
    outlined: &'a HashSet<TextRange>,
    out: &'a mut HashSet<DefinitionId>,
}

impl SourceReads<'_> {
    pub(crate) fn initializer(mut self, stmt: ast::Stmt<'_>) {
        self.initializer = true;
        self.visit_stmt(stmt);
    }

    fn defaults(&mut self, params: ast::Parameters<'_>) {
        for param in params.iter_non_variadic() {
            if let Some(default) = param.default() {
                self.visit_expr(default);
            }
        }
    }
}

impl<'ast> Visitor<'ast> for SourceReads<'_> {
    fn visit_expr(&mut self, expr: ast::Expr<'ast>) {
        match expr.classify() {
            ast::ExprKind::Name(name) if name.ctx().is_load() => {
                self.graph.resolve_read(self.owner, expr, self.out);
            }
            ast::ExprKind::Attribute(attr)
                if attr.ctx().is_load() && namespace_root(attr.value()).is_name_expr() =>
            {
                self.graph.resolve_read(self.owner, expr, self.out);
            }
            ast::ExprKind::Lambda(lambda) => {
                if let Some(params) = &lambda.parameters() {
                    self.defaults(*params);
                }
                if !self.outlined.contains(&lambda.range()) {
                    self.visit_expr(lambda.body());
                }
            }
            _ => walk_expr(self, expr.classify()),
        }
    }

    fn visit_body(&mut self, body: ast::Suite<'ast>) {
        if let Some(first) = body.first()
            && self
                .graph
                .entry_profile
                .excluded(self.owner, first.start())
                .is_some()
        {
            return;
        }
        for stmt in body {
            self.visit_stmt(stmt);
        }
    }

    fn visit_stmt(&mut self, stmt: ast::Stmt<'ast>) {
        match stmt.classify() {
            ast::StmtKind::If(guard)
                if guard.elif_else_clauses().is_empty()
                    && self.graph.resolve(self.owner, guard.test())
                        == Some(Binding::Intrinsic(Intrinsic::TypeChecking)) =>
            {
                self.visit_expr(guard.test());
            }
            ast::StmtKind::If(branch) if self.graph.reachable_only() => {
                for (test, body, taken) in self.graph.if_clauses(self.owner, branch, true) {
                    if let (Some(test), None) = (test, taken) {
                        self.visit_expr(test);
                    }
                    if taken != Some(false) {
                        self.visit_body(body);
                    }
                }
            }
            ast::StmtKind::FunctionDef(def) => {
                for decorator in def.decorator_list() {
                    self.visit_expr(decorator.expression());
                }
                self.defaults(def.parameters());
                if !self.initializer && !self.outlined.contains(&def.range()) {
                    self.visit_body(def.body());
                }
            }
            ast::StmtKind::AnnAssign(assign) => {
                if let Some(value) = &assign.value() {
                    self.visit_expr(*value);
                }
                self.visit_expr(assign.target());
            }
            ast::StmtKind::Assert(_) if self.graph.python_optimization() > 0 => {}
            ast::StmtKind::TypeAlias(_) => {}
            _ => walk_stmt(self, stmt.classify()),
        }
    }
}
