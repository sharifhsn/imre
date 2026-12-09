//! Function-local imports.
//!
//! A sealed standard-library module has no observable initialization, so importing
//! it in a function only binds names. A source module joins the graph once every
//! start-up import has been scanned. If nothing imports it at module level its
//! initializer stays out of the start-up order and runs at the first import
//! statement that executes, guarded so that it runs at most once.

use ast::statement_visitor::{StatementVisitor, walk_stmt};

use super::*;

/// A name bound by an import statement inside a function body.
pub(super) struct LocalStaticImport {
    pub(super) name: String,
    pub(super) target: LocalTarget,
    pub(super) alias: TextRange,
    pub(super) body: TextRange,
    pub(super) initialized: TextSize,
}

pub(super) enum LocalTarget {
    /// A sealed module, or the symbol a from-import copies out of it.
    Sealed {
        module: String,
        symbol: Option<String>,
    },
    /// What the name is in a source module: the module itself, a definition or a value.
    Bound(Binding),
}

/// Which modules start at most once, and which import statements start them.
#[derive(Default)]
pub(crate) struct GuardedModules {
    /// Modules from this id on were first loaded by a function-local import.
    first_local: ModuleId,
    /// Modules first loaded by a module-level import nested in control flow.
    lazy: BTreeSet<ModuleId>,
    /// (importer, module): an import nested in the importer's control flow loaded the
    /// module, so the importer starts it at that statement and nowhere else.
    site_started: HashSet<(ModuleId, ModuleId)>,
    guarded: BTreeSet<ModuleId>,
    /// The guarded modules an import statement starts, in order, by its module and end.
    sites: HashMap<(ModuleId, TextSize), Vec<ModuleId>>,
}

/// An import that raises `ModuleNotFoundError` where it runs: `name` cannot be found,
/// by this statement or by a module this statement starts.
#[derive(Clone)]
pub(crate) struct AbsentImport {
    pub(crate) name: String,
    /// What `imre check` says about the statement.
    pub(crate) note: String,
}

/// A statement the general rule does not cover keeps the ordinary diagnostic.
const UNSUPPORTED: &str = "unsupported function-local import";

/// An import in module-level control flow that the general rule does not cover.
const UNSUPPORTED_NESTED: &str = "an import that runs after other module statements must name a source module or a sealed standard-library export";

/// Why a function-local import is not bound by the loader.
enum Refusal {
    /// The statement is outside the rule. Whatever it loaded is complete.
    Statement(String),
    /// A module failed to load.
    Load(String),
    /// The statement starts these modules, in order, and then raises.
    Absent(Vec<ModuleId>, String),
}

/// The import statements of one function, with the body their names are local to.
fn function_imports<'a>(
    function: &'a ast::StmtFunctionDef,
    imports: &mut Vec<(TextRange, &'a ast::Stmt)>,
) {
    struct Imports<'a, 'b> {
        body: TextRange,
        found: &'b mut Vec<(TextRange, &'a ast::Stmt)>,
    }
    impl<'a> StatementVisitor<'a> for Imports<'a, '_> {
        fn visit_stmt(&mut self, stmt: &'a ast::Stmt) {
            match stmt {
                ast::Stmt::Import(_) | ast::Stmt::ImportFrom(_) => {
                    self.found.push((self.body, stmt));
                }
                ast::Stmt::FunctionDef(inner) => function_imports(inner, self.found),
                ast::Stmt::ClassDef(_) => {}
                _ => walk_stmt(self, stmt),
            }
        }
    }
    let Some(first) = function.body.first() else {
        return;
    };
    let mut visitor = Imports {
        body: TextRange::new(first.start(), function.end()),
        found: imports,
    };
    visitor.visit_body(&function.body);
}

/// The import statements a module body executes, outside its definitions.
fn module_imports<'a>(suite: &'a [ast::Stmt], imports: &mut Vec<&'a ast::Stmt>) {
    struct Imports<'a, 'b>(&'b mut Vec<&'a ast::Stmt>);
    impl<'a> StatementVisitor<'a> for Imports<'a, '_> {
        fn visit_stmt(&mut self, stmt: &'a ast::Stmt) {
            match stmt {
                ast::Stmt::Import(_) | ast::Stmt::ImportFrom(_) => self.0.push(stmt),
                ast::Stmt::FunctionDef(_) | ast::Stmt::ClassDef(_) => {}
                _ => walk_stmt(self, stmt),
            }
        }
    }
    Imports(imports).visit_body(suite);
}

/// The names an import statement binds in its scope.
pub(super) fn imported_names(statement: &ast::Stmt) -> Vec<&str> {
    match statement {
        ast::Stmt::Import(import) => import
            .names
            .iter()
            .map(|alias| match &alias.asname {
                Some(name) => name.as_str(),
                None => alias.name.split('.').next().unwrap_or_default(),
            })
            .collect(),
        ast::Stmt::ImportFrom(import) => import
            .names
            .iter()
            .map(|alias| alias.asname.as_ref().unwrap_or(&alias.name).as_str())
            .collect(),
        _ => Vec::new(),
    }
}

/// How many statements of a module's own scope bind each name: assignments, imports,
/// definitions, loop and `with` targets and handler names, in any suite outside a
/// function or class body.
fn module_binding_counts(suite: &[ast::Stmt]) -> HashMap<&str, usize> {
    use ast::visitor::{Visitor, walk_expr};
    struct Targets<'a, 'b>(&'b mut HashMap<&'a str, usize>);
    impl<'a> Visitor<'a> for Targets<'a, '_> {
        fn visit_expr(&mut self, expr: &'a ast::Expr) {
            match expr {
                ast::Expr::Name(name) => *self.0.entry(name.id.as_str()).or_default() += 1,
                ast::Expr::Tuple(_) | ast::Expr::List(_) | ast::Expr::Starred(_) => {
                    walk_expr(self, expr)
                }
                _ => {}
            }
        }
    }
    struct Bindings<'a, 'b>(&'b mut HashMap<&'a str, usize>);
    impl<'a> StatementVisitor<'a> for Bindings<'a, '_> {
        fn visit_stmt(&mut self, stmt: &'a ast::Stmt) {
            let mut count = |name: &'a str| *self.0.entry(name).or_default() += 1;
            match stmt {
                ast::Stmt::FunctionDef(function) => count(function.name.as_str()),
                ast::Stmt::ClassDef(class) => count(class.name.as_str()),
                ast::Stmt::Import(_) | ast::Stmt::ImportFrom(_) => {
                    imported_names(stmt).into_iter().for_each(count);
                }
                _ => {
                    match stmt {
                        ast::Stmt::Assign(assign) => {
                            assign.targets.iter().for_each(|t| Targets(self.0).visit_expr(t));
                        }
                        ast::Stmt::AnnAssign(assign) if assign.value.is_some() => {
                            Targets(self.0).visit_expr(&assign.target);
                        }
                        ast::Stmt::AugAssign(assign) => Targets(self.0).visit_expr(&assign.target),
                        ast::Stmt::For(each) => Targets(self.0).visit_expr(&each.target),
                        ast::Stmt::With(with) => {
                            for item in &with.items {
                                if let Some(target) = &item.optional_vars {
                                    Targets(self.0).visit_expr(target);
                                }
                            }
                        }
                        ast::Stmt::Try(guard) => {
                            for ast::ExceptHandler::ExceptHandler(handler) in &guard.handlers {
                                if let Some(name) = &handler.name {
                                    *self.0.entry(name.as_str()).or_default() += 1;
                                }
                            }
                        }
                        _ => {}
                    }
                    walk_stmt(self, stmt);
                }
            }
        }
    }
    let mut counts = HashMap::new();
    Bindings(&mut counts).visit_body(suite);
    counts
}

/// A function or class of the module that reads one of `names`, directly or through
/// another such definition, and that module code before `at` calls: in CPython that
/// call raises NameError, because the import that binds the name has not run yet.
pub(super) fn read_before_import<'a>(
    suite: &'a [ast::Stmt],
    names: &[&str],
    at: TextSize,
) -> Option<&'a str> {
    use ast::visitor::{Visitor, walk_expr, walk_stmt as walk_any};
    #[derive(Default)]
    struct Loads<'a>(Vec<(&'a str, TextSize)>, HashSet<&'a str>, bool);
    impl<'a> Visitor<'a> for Loads<'a> {
        fn visit_expr(&mut self, expr: &'a ast::Expr) {
            // Module code runs a definition only by calling it: `calls` keeps the
            // names it calls, not every name it mentions.
            if self.2 {
                if let ast::Expr::Call(call) = expr
                    && let ast::Expr::Name(name) = call.func.as_ref()
                {
                    self.0.push((name.id.as_str(), name.range.start()));
                }
            } else if let ast::Expr::Name(name) = expr {
                if name.ctx.is_load() {
                    self.0.push((name.id.as_str(), name.range.start()));
                } else {
                    self.1.insert(name.id.as_str());
                }
            }
            walk_expr(self, expr);
        }
        fn visit_parameter(&mut self, parameter: &'a ast::Parameter) {
            self.1.insert(parameter.name.as_str());
            ast::visitor::walk_parameter(self, parameter);
        }
    }
    // Definitions of the module's own scope and the names their bodies read, and the
    // names module-level code reads with their positions.
    struct Definitions<'a>(Vec<(&'a str, Vec<&'a str>)>, Loads<'a>);
    impl<'a> StatementVisitor<'a> for Definitions<'a> {
        fn visit_stmt(&mut self, stmt: &'a ast::Stmt) {
            let (name, decorators) = match stmt {
                ast::Stmt::FunctionDef(function) => {
                    (function.name.as_str(), function.decorator_list.as_slice())
                }
                ast::Stmt::ClassDef(class) => (class.name.as_str(), class.decorator_list.as_slice()),
                // A compound statement evaluates its tests and iterables itself; its
                // suites are module code in turn.
                ast::Stmt::If(node) => {
                    self.1.visit_expr(&node.test);
                    for clause in &node.elif_else_clauses {
                        if let Some(test) = &clause.test {
                            self.1.visit_expr(test);
                        }
                    }
                    return walk_stmt(self, stmt);
                }
                ast::Stmt::For(node) => {
                    self.1.visit_expr(&node.iter);
                    return walk_stmt(self, stmt);
                }
                ast::Stmt::While(node) => {
                    self.1.visit_expr(&node.test);
                    return walk_stmt(self, stmt);
                }
                ast::Stmt::With(node) => {
                    for item in &node.items {
                        self.1.visit_expr(&item.context_expr);
                    }
                    return walk_stmt(self, stmt);
                }
                ast::Stmt::Try(_) | ast::Stmt::Match(_) => return walk_stmt(self, stmt),
                _ => return walk_any(&mut self.1, stmt),
            };
            // A decorator is called where the definition runs.
            for decorator in decorators {
                let target = match &decorator.expression {
                    ast::Expr::Call(call) => call.func.as_ref(),
                    other => other,
                };
                if let ast::Expr::Name(called) = target {
                    self.1.0.push((called.id.as_str(), called.range.start()));
                }
                self.1.visit_expr(&decorator.expression);
            }
            let mut reads = Loads::default();
            match stmt {
                // Creating an instance runs the class's constructors, not its other
                // methods; the class body itself ran where the class was defined.
                ast::Stmt::ClassDef(class) => {
                    for member in &class.body {
                        match member {
                            ast::Stmt::FunctionDef(method)
                                if !matches!(
                                    method.name.as_str(),
                                    "__init__" | "__new__" | "__post_init__"
                                ) => {}
                            _ => walk_any(&mut reads, member),
                        }
                    }
                }
                _ => walk_any(&mut reads, stmt),
            }
            // A name the definition binds itself is its own local, not the import's.
            let Loads(loads, locals, _) = reads;
            self.0.push((
                name,
                loads
                    .into_iter()
                    .map(|(read, _)| read)
                    .filter(|read| !locals.contains(read))
                    .collect(),
            ));
        }
    }
    let mut definitions = Definitions(Vec::new(), Loads(Vec::new(), HashSet::new(), true));
    definitions.visit_body(suite);
    let Definitions(definitions, Loads(loads, ..)) = definitions;
    let mut tainted: HashSet<&str> = HashSet::new();
    loop {
        let before = tainted.len();
        for (name, reads) in &definitions {
            if reads
                .iter()
                .any(|read| names.contains(read) || tainted.contains(read))
            {
                tainted.insert(name);
            }
        }
        if tainted.len() == before {
            break;
        }
    }
    loads
        .into_iter()
        .find(|(read, start)| *start < at && tainted.contains(read))
        .map(|(read, _)| read)
}

/// Every package on the way to `name`, then `name` itself, as Python imports them.
fn import_chain(name: &str) -> impl Iterator<Item = &str> {
    name.match_indices('.')
        .map(|(dot, _)| &name[..dot])
        .chain(std::iter::once(name))
}

impl Loader<'_> {
    /// Resolve the function-local imports of every scanned module. A source module
    /// found only here is scanned now, after the start-up order is complete, and so
    /// are the modules it imports in turn.
    pub(super) fn load_local_imports(&mut self, entry: ModuleId) -> Result<GuardedModules, String> {
        let mut guards = GuardedModules {
            first_local: self.modules.len(),
            lazy: std::mem::take(&mut self.lazy),
            site_started: std::mem::take(&mut self.site_started),
            ..GuardedModules::default()
        };
        guards.guarded.extend(guards.lazy.iter().copied());
        for (site, started) in std::mem::take(&mut self.nested_sites) {
            guards.guarded.extend(started.iter().copied());
            guards.sites.insert(site, started);
        }
        self.lazy_from = Some(guards.first_local);
        let mut next = 0;
        while let Some(&id) = self.scanned.get(next) {
            next += 1;
            let parsed = self.modules[id].parsed.clone();
            let suite = &parsed.suite()[self.modules[id].checked_statements()];
            let mut found = Vec::new();
            for stmt in suite {
                match stmt {
                    ast::Stmt::FunctionDef(f) => function_imports(f, &mut found),
                    ast::Stmt::ClassDef(c) => {
                        for f in c.body.iter().filter_map(ast::Stmt::as_function_def_stmt) {
                            function_imports(f, &mut found);
                        }
                    }
                    _ => {}
                }
            }
            for (body, statement) in found {
                let modules = self.modules.len();
                let segments = self.initialization.len();
                match self.local_import(id, statement) {
                    Ok((names, mut started)) => {
                        // A sealed import can load a source that implements it.
                        started.extend(modules..self.modules.len());
                        let mut seen = HashSet::new();
                        started.retain(|module| seen.insert(*module));
                        self.modules[id].local_static_imports.extend(names.into_iter().map(
                            |(name, alias, target)| LocalStaticImport {
                                name,
                                target,
                                alias,
                                body,
                                initialized: statement.end(),
                            },
                        ));
                        guards.guarded.extend(started.iter().copied());
                        if !started.is_empty() {
                            guards.sites.insert((id, statement.end()), started);
                        }
                    }
                    Err(Refusal::Absent(mut started, name)) => {
                        let mut seen = HashSet::new();
                        started.retain(|module| seen.insert(*module));
                        guards.guarded.extend(started.iter().copied());
                        if !started.is_empty() {
                            guards.sites.insert((id, statement.end()), started);
                        }
                        self.record_absent(id, statement, name);
                    }
                    // A module that failed part of the way through loading cannot be compiled.
                    Err(Refusal::Load(error))
                        if modules != self.modules.len()
                            || segments != self.initialization.len() =>
                    {
                        return Err(self.modules[id].error(statement, &error));
                    }
                    // The statement keeps its ordinary lowering, which reports it
                    // if the function is compiled.
                    Err(Refusal::Load(reason) | Refusal::Statement(reason)) => {
                        if reason != UNSUPPORTED {
                            self.modules[id]
                                .local_import_errors
                                .insert(statement.end(), reason);
                        }
                    }
                }
            }
        }
        guards.guarded.extend(guards.first_local..self.modules.len());
        self.close_guards(&mut guards, entry)?;
        Ok(guards)
    }

    /// The names one import statement binds in its function, and the source
    /// modules it starts, parents first.
    #[expect(clippy::type_complexity)]
    fn local_import(
        &mut self,
        id: ModuleId,
        statement: &ast::Stmt,
    ) -> Result<(Vec<(String, TextRange, LocalTarget)>, Vec<ModuleId>), Refusal> {
        let unsupported = || Refusal::Statement(UNSUPPORTED.into());
        let source_importer = !self.modules[id].bundled && self.modules[id].archive.is_none();
        let mut names = Vec::new();
        let mut started = Vec::new();
        match statement {
            ast::Stmt::Import(import) if !import.is_lazy => {
                for alias in &import.names {
                    let name = alias.name.as_str();
                    if self.sealed_local_module(name).map_err(Refusal::Load)?.is_some() {
                        // Resolution here proves this module exists even if
                        // ty's bundled typeshed has no corresponding stub.
                        self.checked_builtin_imports.push((id, alias.range()));
                        let (local, module) = match &alias.asname {
                            Some(local) => (local.as_str(), name),
                            // The metadata child is read through its package's name.
                            None if name == "importlib.metadata" => ("importlib", name),
                            None => {
                                let root = name.split('.').next().unwrap();
                                (root, root)
                            }
                        };
                        names.push((
                            local.to_owned(),
                            alias.range(),
                            LocalTarget::Sealed {
                                module: module.to_owned(),
                                symbol: None,
                            },
                        ));
                        continue;
                    }
                    if !source_importer {
                        return Err(unsupported());
                    }
                    let loaded = self.load_source(name, ImportUse::Definitions);
                    self.absent_start(name, loaded.as_ref().err(), &mut started)?;
                    loaded.map_err(Refusal::Load)?;
                    let (local, binding) = match &alias.asname {
                        Some(local) => (
                            local.as_str(),
                            self.aliased_import(name).map_err(Refusal::Statement)?,
                        ),
                        None => {
                            let root = name.split('.').next().unwrap();
                            (root, Binding::Module(self.by_name[root]))
                        }
                    };
                    started.extend(import_chain(name).filter_map(|part| self.by_name.get(part)));
                    names.push((local.to_owned(), alias.range(), LocalTarget::Bound(binding)));
                }
            }
            ast::Stmt::ImportFrom(import) if !import.is_lazy => {
                if import.names.iter().any(|alias| alias.name.as_str() == "*") {
                    return Err(unsupported());
                }
                let name = self.import_name(id, import).map_err(Refusal::Statement)?;
                if import.level == 0
                    && let Some(owner) = self.sealed_local_module(&name).map_err(Refusal::Load)?
                {
                    // Mutable exports of these two are bound where the statement runs.
                    if matches!(name.as_str(), "sys" | "builtins") {
                        return Err(unsupported());
                    }
                    for alias in &import.names {
                        let symbol = alias.name.as_str();
                        match owner.symbol(symbol) {
                            Some(Binding::Intrinsic(symbol))
                                if !matches!(symbol, Intrinsic::Declaration(_)) => {}
                            Some(_) => return Err(unsupported()),
                            None => {
                                return Err(Refusal::Statement(format!(
                                    "unsupported sealed standard-library export {name}.{symbol}"
                                )));
                            }
                        }
                        // Typeshed omits CPython's private _translate companion. The import
                        // was resolved above against the sealed module's real export.
                        if name == "fnmatch" && symbol == "_translate" {
                            self.checked_builtin_imports.push((id, alias.range()));
                        }
                        names.push((
                            alias.asname.as_ref().unwrap_or(&alias.name).to_string(),
                            alias.range(),
                            LocalTarget::Sealed {
                                module: name.clone(),
                                symbol: Some(symbol.to_owned()),
                            },
                        ));
                    }
                    return Ok((names, started));
                }
                if !source_importer {
                    return Err(unsupported());
                }
                let loaded = self.load_source(&name, ImportUse::Named);
                self.absent_start(&name, loaded.as_ref().err(), &mut started)?;
                let target = loaded.map_err(Refusal::Load)?;
                started.extend(import_chain(&name).filter_map(|part| self.by_name.get(part)));
                for alias in &import.names {
                    let member = alias.name.as_str();
                    let binding = match self.modules[target].export(member) {
                        Some(binding) => binding,
                        None if self.modules[target].is_package => self
                            .package_child(target, member, false)
                            .map_err(Refusal::Load)?,
                        None => {
                            return Err(Refusal::Statement(format!(
                                "module {name:?} has no static binding {member:?}"
                            )));
                        }
                    };
                    match binding {
                        Binding::Module(child) => {
                            self.activate_definitions(child).map_err(Refusal::Load)?;
                            started.push(child);
                            if let Some(absent) = &self.modules[child].absent {
                                return Err(Refusal::Absent(started, absent.name.clone()));
                            }
                        }
                        // The statement copies the value it finds; a rebound value would
                        // need that copy kept in the function.
                        Binding::Value(def)
                            if self.modules[def.module]
                                .rebound_values
                                .contains(&def.statement) =>
                        {
                            return Err(Refusal::Statement(format!(
                                "a function-local import of the rebound value {member:?} is unsupported"
                            )));
                        }
                        Binding::Definition(_)
                        | Binding::Value(_)
                        | Binding::ImportedValue(..)
                        | Binding::TypeAlias(..)
                        | Binding::IntrinsicModule(_)
                        | Binding::Intrinsic(_) => {}
                        Binding::RegisteredClass(_)
                        | Binding::RegisteredValue(_)
                        | Binding::ConditionalValue
                        | Binding::RuntimeClass => return Err(unsupported()),
                    }
                    names.push((
                        alias.asname.as_ref().unwrap_or(&alias.name).to_string(),
                        alias.range(),
                        LocalTarget::Bound(binding),
                    ));
                }
            }
            _ => return Err(unsupported()),
        }
        Ok((names, started))
    }

    /// Bind the imports that a module-level `if`, `try`, loop or `with` statement of
    /// `id` contains. Each starts the modules it names where it runs, once: a module
    /// that only such an import loads stays out of the start-up order. `false` when
    /// the statement has no import this rule covers.
    pub(super) fn nested_imports(
        &mut self,
        id: ModuleId,
        statement: &ast::Stmt,
    ) -> Result<bool, String> {
        if !self.runs_imports_in_place(id)
            || !matches!(
                statement,
                ast::Stmt::If(_)
                    | ast::Stmt::Try(_)
                    | ast::Stmt::With(_)
                    | ast::Stmt::For(_)
                    | ast::Stmt::While(_)
            )
        {
            return Ok(false);
        }
        let mut statements = Vec::new();
        match statement {
            // The suite of a type-checking test never runs.
            ast::Stmt::If(guard)
                if resolve_binding(&self.modules, id, &guard.test)
                    == Some(Binding::Intrinsic(Intrinsic::TypeChecking)) =>
            {
                for clause in &guard.elif_else_clauses {
                    module_imports(&clause.body, &mut statements);
                }
            }
            _ => module_imports(std::slice::from_ref(statement), &mut statements),
        }
        if statements.is_empty()
            || statements.iter().any(|nested| match nested {
                ast::Stmt::Import(import) => import.is_lazy,
                ast::Stmt::ImportFrom(import) => {
                    import.is_lazy || import.names.iter().any(|alias| alias.name.as_str() == "*")
                }
                _ => false,
            })
        {
            return Ok(false);
        }
        // A name that another statement of the module also binds, such as a handler's
        // fallback or the other branch of a test, has a value that depends on the path
        // taken. It keeps the conditional-binding rules.
        let counts = module_binding_counts(self.modules[id].parsed.syntax().body.as_slice());
        if statements.iter().any(|nested| {
            imported_names(nested)
                .into_iter()
                .any(|name| counts.get(name).copied().unwrap_or(0) > 1)
        }) {
            return Ok(false);
        }
        for nested in statements {
            if let Some(reader) = read_before_import(
                &self.modules[id].parsed.syntax().body,
                &imported_names(nested),
                nested.start(),
            ) {
                return Err(self.modules[id].error(
                    nested,
                    &format!(
                        "imports must precede executable module statements: `{reader}` reads a name this import binds and runs before it"
                    ),
                ));
            }
            if let Some(absent) = self.lazy_import(id, nested)? {
                self.record_absent(id, nested, absent);
            }
        }
        Ok(true)
    }

    /// Bind one module-level import of `id` that runs after other statements of the
    /// module, or inside its control flow. The modules it names start where it runs.
    /// `Some` names the module that cannot be found: the statement raises there.
    pub(super) fn lazy_import(
        &mut self,
        id: ModuleId,
        nested: &ast::Stmt,
    ) -> Result<Option<String>, String> {
        let modules = self.modules.len();
        let segments = self.initialization.len();
        let outermost = self.lazy_floor.is_none();
        if outermost {
            self.lazy_floor = Some(modules);
        }
        let bound = self.local_import(id, nested);
        if outermost {
            self.lazy_floor = None;
        }
        // What the statement loaded starts where the statement runs. Its segments keep
        // their place in the order, before the segment that reads their values.
        self.lazy.extend(modules..self.modules.len());
        self.site_started
            .extend((modules..self.modules.len()).map(|loaded| (id, loaded)));
        let partial = segments != self.initialization.len() || modules != self.modules.len();
        let mut absent = None;
        let started = match bound {
            Ok((names, mut started)) => {
                started.extend(modules..self.modules.len());
                for (name, alias, target) in names {
                    let binding = match target {
                        LocalTarget::Bound(binding) => Some(binding),
                        LocalTarget::Sealed { module, symbol } => IntrinsicModule::named(&module)
                            .and_then(|owner| match symbol {
                                None => Some(Binding::IntrinsicModule(owner)),
                                Some(symbol) => owner.symbol(&symbol),
                            }),
                    };
                    let Some(binding) = binding else {
                        return Err(self.modules[id].error(nested, UNSUPPORTED_NESTED));
                    };
                    self.bind(id, &name, binding, &alias).map_err(|error| {
                        format!("{error}; an import that runs after other module statements needs a name that nothing else binds")
                    })?;
                }
                self.modules[id].nested_imports.insert(nested.end());
                started
            }
            Err(Refusal::Absent(started, name)) => {
                absent = Some(name);
                started
            }
            Err(Refusal::Load(error)) if partial => {
                return Err(self.modules[id].error(nested, &error));
            }
            Err(Refusal::Load(reason) | Refusal::Statement(reason)) => {
                let reason = if reason == UNSUPPORTED {
                    UNSUPPORTED_NESTED
                } else {
                    &reason
                };
                return Err(self.modules[id].error(nested, reason));
            }
        };
        let mut seen = HashSet::new();
        let started: Vec<_> = started
            .into_iter()
            .filter(|target| *target != id && seen.insert(*target))
            .collect();
        if !started.is_empty() {
            self.nested_sites.push(((id, nested.end()), started));
        }
        Ok(absent)
    }

    /// Whether an import of module `id` that runs after other module statements, or
    /// inside module-level control flow, starts what it names where it runs.
    ///
    /// Never in the program's entry module: the shared trunk refuses an import after an
    /// executable statement there on purpose ("imports must precede executable module
    /// statements"; the .NET backend relies on it). Lifting that for the entry module is
    /// a separate decision, and this is the one place it would be made.
    pub(super) fn runs_imports_in_place(&self, id: ModuleId) -> bool {
        let module = &self.modules[id];
        crate::NATIVE_ONLY
            && !self.strict
            && !self.is_entry(id)
            && !module.bundled
            && module.archive.is_none()
    }

    /// Whether module `id` starts at an import statement, not at start-up.
    pub(super) fn starts_lazily(&self, id: ModuleId) -> bool {
        self.lazy_from.is_some_and(|first| id >= first)
            || self.lazy_floor.is_some_and(|first| id >= first)
            || self.lazy.contains(&id)
    }

    /// Whether importing `name` raises `ModuleNotFoundError` where it runs: a module on
    /// the way to it is not found (`error` is what loading it reported), or one that is
    /// found never finishes starting. The modules that do start are added to `started`.
    fn absent_start(
        &self,
        name: &str,
        error: Option<&String>,
        started: &mut Vec<ModuleId>,
    ) -> Result<(), Refusal> {
        // `--strict` keeps an unresolved import an error wherever it is written.
        if self.strict {
            return Ok(());
        }
        let mut chain = Vec::new();
        for part in import_chain(name) {
            let Some(&module) = self.by_name.get(part) else {
                let missing = error.and_then(|error| unresolved_module(error));
                if missing != Some(part) {
                    return Ok(());
                }
                started.extend(chain);
                return Err(Refusal::Absent(std::mem::take(started), part.to_owned()));
            };
            chain.push(module);
            if let Some(absent) = &self.modules[module].absent {
                started.extend(chain);
                return Err(Refusal::Absent(std::mem::take(started), absent.name.clone()));
            }
        }
        Ok(())
    }

    /// Record that `statement` of `id` raises because `name` cannot be found.
    fn record_absent(&mut self, id: ModuleId, statement: &ast::Stmt, name: String) -> AbsentImport {
        // The compiled statement raises what ty reports as unresolved.
        match statement {
            ast::Stmt::Import(import) => {
                for alias in &import.names {
                    self.checked_builtin_imports.push((id, alias.range()));
                    self.checked_builtin_imports.push((id, alias.name.range()));
                }
            }
            ast::Stmt::ImportFrom(import) => {
                self.checked_builtin_imports.push((id, import.range()));
                if let Some(module) = &import.module {
                    self.checked_builtin_imports.push((id, module.range()));
                }
                for alias in &import.names {
                    self.checked_builtin_imports.push((id, alias.range()));
                    self.checked_builtin_imports.push((id, alias.name.range()));
                }
            }
            _ => {}
        }
        let module = &mut self.modules[id];
        let prefix = &module.source[..usize::from(statement.start())];
        let line = prefix.bytes().filter(|&byte| byte == b'\n').count() + 1;
        let column = prefix.rsplit('\n').next().unwrap_or("").chars().count() + 1;
        let absent = AbsentImport {
            note: format!(
                "{}:{line}:{column}: note: no module named '{name}' was found; this import raises ModuleNotFoundError if it runs",
                module.path.display()
            ),
            name,
        };
        module.absent_imports.insert(statement.end(), absent.clone());
        absent
    }

    /// Whether a module-level import of a module that starts at a function-local
    /// import raises where it runs. `error` is what binding the statement reported.
    pub(super) fn absent_module_import(
        &self,
        id: ModuleId,
        statement: &ast::Stmt,
        error: Option<&String>,
    ) -> Option<String> {
        // A handler of an enclosing `try` could catch the error and continue the module.
        if !self.starts_lazily(id) || self.modules[id].parsed.protected(statement.range())
        {
            return None;
        }
        let mut started = Vec::new();
        let absent = match statement {
            ast::Stmt::Import(import) => import
                .names
                .iter()
                .try_for_each(|alias| self.absent_start(alias.name.as_str(), error, &mut started)),
            ast::Stmt::ImportFrom(import) => {
                let name = self.import_name(id, import).ok()?;
                self.absent_start(&name, error, &mut started).and_then(|()| {
                    import.names.iter().try_for_each(|alias| {
                        self.absent_start(&format!("{name}.{}", alias.name), None, &mut started)
                    })
                })
            }
            _ => Ok(()),
        };
        match absent {
            Err(Refusal::Absent(_, name)) => Some(name),
            _ => None,
        }
    }

    /// End module `id` at `statement`, which raises where it runs.
    pub(super) fn cut(&mut self, id: ModuleId, statement: &ast::Stmt, absent: String) {
        let absent = self.record_absent(id, statement, absent);
        let module = &mut self.modules[id];
        module.absent = Some(absent);
        module.parsed.cut(statement.range());
        let folded = module.parsed.folded_module();
        self.session.set_folded(id, folded);
    }

    /// A sealed module, resolved as a start-up import would resolve it.
    fn sealed_local_module(&mut self, name: &str) -> Result<Option<IntrinsicModule>, String> {
        self.intrinsic_module(name, None)
    }

    /// A guarded module can start before the start-up order reaches it. Whatever
    /// its own body imports must then start with it, so those modules are guarded
    /// too, as is every module whose start-up lies inside a guarded module's.
    fn close_guards(&self, guards: &mut GuardedModules, entry: ModuleId) -> Result<(), String> {
        let mut pending: Vec<ModuleId> = guards.guarded.iter().copied().collect();
        while let Some(id) = pending.pop() {
            let module = &self.modules[id];
            let mut add = |target: ModuleId, pending: &mut Vec<ModuleId>| {
                if target != id && guards.guarded.insert(target) {
                    pending.push(target);
                }
            };
            let segments = || {
                self.initialization
                    .iter()
                    .enumerate()
                    .filter(move |(_, (owner, _))| *owner == id)
                    .map(|(at, _)| at)
            };
            if let (Some(first), Some(last)) = (segments().next(), segments().last()) {
                for (owner, _) in &self.initialization[first..last] {
                    add(*owner, &mut pending);
                }
            }
            let mut statements = Vec::new();
            module_imports(
                &module.parsed.suite()[module.checked_statements()],
                &mut statements,
            );
            for statement in statements {
                let mut started = Vec::new();
                let mut start = |name: &str| {
                    started.extend(import_chain(name).filter_map(|part| self.by_name.get(part)));
                };
                match statement {
                    ast::Stmt::Import(import) => {
                        for alias in &import.names {
                            start(alias.name.as_str());
                        }
                    }
                    ast::Stmt::ImportFrom(import) => {
                        let Ok(name) = self.import_name(id, import) else {
                            continue;
                        };
                        start(&name);
                        for alias in &import.names {
                            start(&format!("{name}.{}", alias.name));
                        }
                    }
                    _ => unreachable!("collected an import statement"),
                }
                let mut seen = HashSet::new();
                started.retain(|target| *target != id && seen.insert(*target));
                if started.is_empty() {
                    continue;
                }
                for &target in &started {
                    add(target, &mut pending);
                }
                guards.sites.insert((id, statement.end()), started);
            }
        }
        // A module that start-up reaches imports a lazy module where the statement runs.
        for (id, module) in self.modules.iter().enumerate() {
            if guards.guarded.contains(&id) || guards.lazy.is_empty() {
                continue;
            }
            let mut statements = Vec::new();
            module_imports(
                &module.parsed.suite()[module.checked_statements()],
                &mut statements,
            );
            for statement in statements {
                if guards.sites.contains_key(&(id, statement.end())) {
                    continue;
                }
                let mut started = Vec::new();
                let mut start = |name: &str| {
                    started.extend(
                        import_chain(name)
                            .filter_map(|part| self.by_name.get(part))
                            .filter(|target| guards.lazy.contains(target)),
                    );
                };
                match statement {
                    ast::Stmt::Import(import) => {
                        for alias in &import.names {
                            start(alias.name.as_str());
                        }
                    }
                    ast::Stmt::ImportFrom(import) => {
                        let Ok(name) = self.import_name(id, import) else {
                            continue;
                        };
                        start(&name);
                        for alias in &import.names {
                            start(&format!("{name}.{}", alias.name));
                        }
                    }
                    _ => unreachable!("collected an import statement"),
                }
                let mut seen = HashSet::new();
                started.retain(|target| *target != id && seen.insert(*target));
                if !started.is_empty() {
                    guards.sites.insert((id, statement.end()), started);
                }
            }
        }
        if guards.guarded.contains(&entry) {
            return Err(
                "a function-local import of the program's entry module is unsupported".into(),
            );
        }
        Ok(())
    }
}

impl SourceGraph {
    /// A local import binds its name throughout the function. `None` means no
    /// import in an enclosing function binds the root name of `expression`.
    pub(super) fn local_import_binding(
        &self,
        module: ModuleId,
        expression: &ast::Expr,
    ) -> Option<Option<Binding>> {
        let imports = &self.modules[module].local_static_imports;
        if imports.is_empty() {
            return None;
        }
        let mut root = expression;
        while let ast::Expr::Attribute(attr) = root {
            root = &attr.value;
        }
        let name = root.as_name_expr()?.id.as_str();
        let mut bound = imports
            .iter()
            .filter(|i| i.name == name && i.body.contains_range(expression.range()))
            .peekable();
        bound.peek()?;
        Some(bound.find_map(|import| self.local_import_value(module, expression, import)))
    }

    fn local_import_value(
        &self,
        module: ModuleId,
        expression: &ast::Expr,
        import: &LocalStaticImport,
    ) -> Option<Binding> {
        if expression.start() < import.initialized {
            return None;
        }
        if matches!(&import.target, LocalTarget::Sealed { module, .. } if module == "importlib.metadata")
        {
            let attr = expression.as_attribute_expr()?;
            return self
                .session
                .is_stdlib_module(module, &attr.value, "importlib.metadata")
                .then(|| {
                    stdlib_symbol(
                        &self.modules,
                        IntrinsicModule::ImportlibMetadata,
                        attr.attr.as_str(),
                    )
                    .ok()
                })?;
        }
        match expression {
            // Only while this statement is the sole binding that reaches the read.
            ast::Expr::Name(_) => {
                if !self.session.has_import_binding(
                    module,
                    expression,
                    import.alias,
                    &self.modules[module].parsed,
                ) {
                    return None;
                }
                match &import.target {
                    LocalTarget::Bound(binding) => Some(*binding),
                    LocalTarget::Sealed {
                        module: owner,
                        symbol,
                    } => {
                        let owner = IntrinsicModule::named(owner)?;
                        match symbol {
                            None => Some(Binding::IntrinsicModule(owner)),
                            Some(symbol) => owner.symbol(symbol),
                        }
                    }
                }
            }
            ast::Expr::Attribute(attribute) => {
                match self.local_import_value(module, &attribute.value, import)? {
                    Binding::Module(target) => self.modules[module].source_attribute(
                        &self.modules[target],
                        attribute,
                        Some(&self.session),
                    ),
                    Binding::IntrinsicModule(target) => {
                        if let Some(binding) = target.symbol(attribute.attr.as_str()) {
                            return Some(binding);
                        }
                        match stdlib_attribute(&self.modules, module, target, attribute) {
                            Ok(binding) => Some(binding),
                            Err(StdlibMiss::Sealed) => None,
                            Err(StdlibMiss::Unclaimed) => {
                                let owner =
                                    self.session.module_name_at(module, &attribute.value)?;
                                (IntrinsicModule::named(owner) == Some(target))
                                    .then(|| {
                                        self.session
                                            .shipped_declaration(owner, attribute.attr.as_str())
                                    })
                                    .flatten()
                            }
                        }
                    }
                    _ => None,
                }
            }
            _ => None,
        }
    }

    /// The loader has already resolved this import and recorded the scope of its binding.
    pub(crate) fn local_static_import(&self, module: ModuleId, stmt: &ast::Stmt) -> bool {
        matches!(stmt, ast::Stmt::Import(_) | ast::Stmt::ImportFrom(_))
            && (self.modules[module].nested_imports.contains(&stmt.end())
                || self.modules[module]
                    .local_static_imports
                    .iter()
                    .any(|i| i.initialized == stmt.end()))
    }

    /// The root name of `expression` is bound by a function-local import of a source module.
    pub(crate) fn local_source_import(&self, module: ModuleId, expression: &ast::Expr) -> bool {
        let mut root = expression;
        while let ast::Expr::Attribute(attr) = root {
            root = &attr.value;
        }
        root.as_name_expr().is_some_and(|name| {
            self.modules[module].local_static_imports.iter().any(|i| {
                i.name == name.id.as_str()
                    && i.body.contains_range(expression.range())
                    && matches!(i.target, LocalTarget::Bound(_))
            })
        })
    }

    /// Why the loader could not bind this function-local import.
    pub(crate) fn local_import_error(&self, module: ModuleId, statement: &ast::Stmt) -> Option<&str> {
        self.modules[module]
            .local_import_errors
            .get(&statement.end())
            .map(String::as_str)
    }

    /// The import raises `ModuleNotFoundError` where it runs.
    pub(crate) fn absent_import(&self, module: ModuleId, statement: &ast::Stmt) -> Option<&AbsentImport> {
        matches!(statement, ast::Stmt::Import(_) | ast::Stmt::ImportFrom(_))
            .then(|| self.modules[module].absent_imports.get(&statement.end()))
            .flatten()
    }

    /// What `imre check` notes about each import that raises where it runs.
    pub(crate) fn absent_import_notes(&self) -> Vec<String> {
        let mut notes = Vec::new();
        for module in &self.modules {
            let mut sites: Vec<_> = module.absent_imports.iter().collect();
            sites.sort_unstable_by_key(|(at, _)| **at);
            notes.extend(sites.into_iter().map(|(_, absent)| absent.note.clone()));
        }
        notes
    }

    /// The guarded modules this import statement starts if they have not started, in order.
    pub(crate) fn import_starts(&self, module: ModuleId, statement: &ast::Stmt) -> &[ModuleId] {
        self.guards
            .sites
            .get(&(module, statement.end()))
            .map_or(&[], Vec::as_slice)
    }

    /// Only an import statement inside `importer`'s control flow starts `module` for it.
    pub(crate) fn starts_at_site(&self, importer: ModuleId, module: ModuleId) -> bool {
        self.guards.site_started.contains(&(importer, module))
    }

    pub(crate) fn is_guarded(&self, module: ModuleId) -> bool {
        self.guards.guarded.contains(&module)
    }

    /// No module-level import reaches this module: it starts at a function-local import.
    pub(crate) fn starts_locally(&self, module: ModuleId) -> bool {
        self.guards.lazy.contains(&module)
            || module >= self.guards.first_local && self.is_guarded(module)
    }
}
