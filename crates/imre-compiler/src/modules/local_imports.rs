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
    guarded: BTreeSet<ModuleId>,
    /// The guarded modules an import statement starts, in order, by its module and end.
    sites: HashMap<(ModuleId, TextSize), Vec<ModuleId>>,
}

/// A statement the general rule does not cover keeps the ordinary diagnostic.
const UNSUPPORTED: &str = "unsupported function-local import";

/// Why a function-local import is not bound by the loader.
enum Refusal {
    /// The statement is outside the rule. Whatever it loaded is complete.
    Statement(String),
    /// A module failed to load.
    Load(String),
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
            ..GuardedModules::default()
        };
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
                    self.load_source(name, ImportUse::Definitions)
                        .map_err(Refusal::Load)?;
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
                let target = self
                    .load_source(&name, ImportUse::Named)
                    .map_err(Refusal::Load)?;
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
            && self.modules[module]
                .local_static_imports
                .iter()
                .any(|i| i.initialized == stmt.end())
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

    /// The guarded modules this import statement starts if they have not started, in order.
    pub(crate) fn import_starts(&self, module: ModuleId, statement: &ast::Stmt) -> &[ModuleId] {
        self.guards
            .sites
            .get(&(module, statement.end()))
            .map_or(&[], Vec::as_slice)
    }

    pub(crate) fn is_guarded(&self, module: ModuleId) -> bool {
        self.guards.guarded.contains(&module)
    }

    /// No module-level import reaches this module: it starts at a function-local import.
    pub(crate) fn starts_locally(&self, module: ModuleId) -> bool {
        module >= self.guards.first_local && self.is_guarded(module)
    }
}
