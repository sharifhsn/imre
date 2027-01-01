//! Resolve direct sibling imports after the ordinary import graph is complete.
//! A function-local import is not a request to run another initializer at startup.
//! A new provider must have no observable definition-time work. For an
//! existing provider, initialization order must prove prior publication.

use super::*;

impl Loader<'_> {
    pub(super) fn local_source_imports(&mut self) -> Result<(), String> {
        if !self.allow_imports {
            return Ok(());
        }
        // Modules added by this pass are never proof of an eager import.
        let eager = self.modules.len();
        let mut next = 0;
        while next < self.modules.len() {
            let id = next;
            next += 1;
            let source = &self.modules[id];
            if source.bundled
                || source.archive.is_some()
                || source.initializer_only
                || source.bindings.contains_key("__package__")
                || source.bindings.contains_key("__spec__")
            {
                continue;
            }
            let parsed = source.parsed.clone();
            for stmt in parsed.suite() {
                match stmt.classify() {
                    ast::StmtKind::FunctionDef(f) => {
                        self.local_definitions(id, f, f.body(), eager)?
                    }
                    ast::StmtKind::ClassDef(c) => {
                        for f in c.body().iter().filter_map(ast::Stmt::as_function_def_stmt) {
                            self.local_definitions(id, f, f.body(), eager)?;
                        }
                    }
                    _ => {}
                }
            }
        }
        Ok(())
    }

    fn local_definitions(
        &mut self,
        id: ModuleId,
        f: ast::StmtFunctionDef<'_>,
        suite: ast::Suite<'_>,
        eager: usize,
    ) -> Result<(), String> {
        let Some(last) = suite.last() else {
            return Ok(());
        };
        for stmt in suite {
            if let ast::StmtKind::If(branch) = stmt.classify() {
                self.local_definitions(id, f, branch.body(), eager)?;
                for clause in branch.elif_else_clauses() {
                    self.local_definitions(id, f, clause.body(), eager)?;
                }
                continue;
            }
            if let ast::StmtKind::With(block) = stmt.classify()
                && !block.is_async()
            {
                // The innermost suite begins only after every manager
                // enters. Its exception may propagate or be suppressed.
                self.protected_import(id, block.body());
                continue;
            }
            if let ast::StmtKind::Try(block) = stmt.classify() {
                if !block.handlers().is_empty() && !block.handlers().iter().any(|h| h.is_star()) {
                    self.protected_import(id, block.body());
                }
                // A local name from an exception handler only dominates
                // subsequent uses in the same handler. Keep the protected
                // suite opaque since import failure there can be caught.
                for handler in block.handlers() {
                    self.local_definitions(id, f, handler.body(), eager)?;
                }
                continue;
            }
            let ast::StmtKind::ImportFrom(import) = stmt.classify() else {
                continue;
            };
            let Some([alias]) = import.names().as_array() else {
                continue;
            };
            if import.is_lazy() || import.level() == 0 || alias.name().as_str() == "*" {
                continue;
            }
            let Ok(name) = self.import_name(id, import) else {
                continue;
            };
            let symbol = alias.name().as_str();
            let binding = if let Some(binding) = self.published_child(&name, symbol, eager) {
                binding
            } else if import.module().is_none() {
                // A bare relative import can run a child initializer or
                // return an arbitrary attribute already present on its parent.
                continue;
            } else if let Some(binding) = self.eager_binding(&name, symbol, eager) {
                binding
            } else if let Some(binding) = self.conditional_binding(id, &name, symbol) {
                binding
            } else {
                let Some(provider) = self.local_provider(&name, symbol)? else {
                    continue;
                };
                let Some(Binding::Definition(def)) = self.modules[provider].export(symbol) else {
                    continue;
                };
                if def.module != provider || self.may_have_getattr(provider) {
                    continue;
                }
                LocalProvider::Definition(def)
            };
            let local = alias.asname().unwrap_or_else(|| alias.name());
            self.modules[id]
                .local_static_imports
                .push(LocalStaticImport {
                    name: local.to_string(),
                    provider: binding,
                    symbol: None,
                    alias: alias.range(),
                    body: TextRange::new(f.body().at(0).start(), f.end()),
                    initialized: stmt.end(),
                    dominated_end: last.end(),
                });
        }
        Ok(())
    }

    /// A local relative import can reuse an already published package
    /// child. Never load a new provider here. Its first import could have
    /// observable side effects, even if no code reads the alias.
    fn published_child(&self, package: &str, name: &str, eager: usize) -> Option<LocalProvider> {
        let &parent = self.by_name.get(package)?;
        let source = &self.modules[parent];
        if parent >= eager
            || !source.is_package
            || self.may_have_getattr(parent)
            || self.session.needs_mutable_slot(parent, name)
        {
            return None;
        }
        let Binding::Module(child) = source.export(name)? else {
            return None;
        };
        let module = &self.modules[child];
        if child >= eager
            || self.scheduled_conditionally(child)
            || module.initializer_only
            || !module.is_python_source()
            || module.name.rsplit_once('.') != Some((package, name))
            || self.may_have_getattr(child)
        {
            return None;
        }
        Some(LocalProvider::PublishedModule(child))
    }

    /// A conditional provider may first run inside the branch selector.
    /// It has a captured initializer, unlike a new out-of-line source
    /// import. Require a direct function binding with no rebinding or
    /// arbitrary decoration. Initializer validation checks its callees.
    fn conditional_binding(
        &mut self,
        caller: ModuleId,
        name: &str,
        symbol: &str,
    ) -> Option<LocalProvider> {
        let &id = self.by_name.get(name)?;
        let source = &self.modules[id];
        if self.scheduled_conditionally(caller)
            || !self.scheduled_conditionally(id)
            || source.initializer_only
            || source.bundled
            || source.is_package
            || !source.is_python_source()
            || self.may_have_getattr(id)
            || self.session.needs_mutable_slot(id, symbol)
        {
            return None;
        }
        let Binding::Definition(def) = source.export(symbol)? else {
            return None;
        };
        if def.module != id
            || !self.initialized(def)
            || source.overloads.contains(&def.statement)
            || source.rebound_values.contains(&def.statement)
        {
            return None;
        }
        let f = source
            .parsed
            .suite()
            .get(def.statement)?
            .as_function_def_stmt()?;
        if f.name().as_str() != symbol
            || f.type_params().is_some()
            || !inert_defaults(f.parameters())
        {
            return None;
        }
        if !f.decorator_list().is_empty() {
            let [decorator] = f.decorator_list().as_array()?;
            let expr = decorator.expression();
            let target = expr.as_call_expr().map_or(expr, |call| call.func());
            if !matches!(
                resolve_binding(&self.modules, id, target),
                Some(Binding::Intrinsic(
                    Intrinsic::LruCache | Intrinsic::FunctionCache
                ))
            ) {
                return None;
            }
        }
        self.guarded
            .use_local(id)
            .then_some(LocalProvider::Definition(def))
    }

    /// A definition or a value in an already scheduled source module
    /// can have a stable identity even when other statements in the module
    /// have effects. Do not move or eliminate those statements. The
    /// consumer must prove publication at every possible initializer call.
    fn eager_binding(&self, name: &str, symbol: &str, eager: usize) -> Option<LocalProvider> {
        let &id = self.by_name.get(name)?;
        if id >= eager || self.modules[id].initializer_only || self.scheduled_conditionally(id) {
            return None;
        }
        self.published_binding(id, symbol)
    }

    pub(super) fn published_binding(&self, id: ModuleId, symbol: &str) -> Option<LocalProvider> {
        let source = &self.modules[id];
        if source.is_package || !source.is_python_source() || self.may_have_getattr(id) {
            return None;
        }
        let binding = source.export(symbol)?;
        let (Binding::Definition(def) | Binding::Value(def)) = binding else {
            return None;
        };
        if def.module != id
            || !self.initialized(def)
            || source.overloads.contains(&def.statement)
            || source.rebound_values.contains(&def.statement)
        {
            return None;
        }
        let statement = source.parsed.suite().get(def.statement)?;
        if matches!(binding, Binding::Value(_)) {
            // A local import snapshots the binding, not the contents. An
            // unchanged provider slot may still hold a mutable mapping.
            // Never treat a re-export or an annotation as the initial store.
            return (value_name(statement) == Some(symbol)
                && module_value(statement).is_some()
                && !self.session.needs_mutable_slot(id, symbol))
            .then_some(LocalProvider::PublishedValue(def));
        }
        let direct = match statement.classify() {
            ast::StmtKind::FunctionDef(f) => f.name().as_str() == symbol && plain_function(f, None),
            ast::StmtKind::ClassDef(c) => {
                c.name().as_str() == symbol
                    && c.decorator_list().is_empty()
                    && c.type_params().is_none()
                    && c.arguments().as_ref().is_none_or(|args| {
                        args.keywords().is_empty()
                            && args.args().iter().all(ast::Expr::is_name_expr)
                    })
            }
            _ => false,
        };
        direct.then_some(LocalProvider::Published(def))
    }

    /// Select the first physical provider under the owning package. Read its
    /// bytes once, so the declaration proof and the checked file cannot differ.
    /// Keep the binding local. Publishing a package child unconditionally would
    /// make it visible even before the first call.
    fn local_provider(&mut self, name: &str, symbol: &str) -> Result<Option<ModuleId>, String> {
        let Some((package, child)) = name.rsplit_once('.') else {
            return Ok(None);
        };
        if let Some(&id) = self.by_name.get(name) {
            let module = &self.modules[id];
            return Ok((!self.scheduled_conditionally(id)
                && !module.initializer_only
                && !module.bundled
                && module.archive.is_none()
                && !module.is_package
                && self.definitions_only(package, module.parsed.suite(), symbol))
            .then_some(id));
        }
        let Some(&parent) = self.by_name.get(package) else {
            return Ok(None);
        };
        if !self.modules[parent].is_package
            || self.modules[parent].bindings.contains_key(child)
            || self.session.initial_module_member(parent, child)
                == Some(crate::analysis::ModuleMember::Data)
        {
            return Ok(None);
        }
        let relative = name.replace('.', "/");
        for root in self.search_order(self.search_roots.len()) {
            if !self.modules[parent].search_roots.contains(root) {
                continue;
            }
            let base = Self::root_at(&self.root, &self.search_roots, root).join(&relative);
            let Some((path, identity, is_package, index, archive)) =
                self.module_file(name, root, &base, true)?
            else {
                continue;
            };
            if is_package || archive.is_some() || self.by_path.contains_key(&identity) {
                return Ok(None);
            }
            let bytes = self
                .fs
                .read_source(&identity)
                .map_err(|e| format!("{}: {e}", path.display()))?;
            let Ok(ModuleText::Disk(source, hash)) = ModuleText::disk(&path, bytes) else {
                return Ok(None);
            };
            let Ok(text) = crate::normalize_source(&source.text, crate::SourceKind::DiskFile)
            else {
                return Ok(None);
            };
            let Ok(parsed) = imre_ast::indentation::prepare(&text).parse_module() else {
                return Ok(None);
            };
            if !self.definitions_only(package, parsed.suite(), symbol) {
                return Ok(None);
            }
            let input = ModuleText::Disk(source, hash);
            let id = self.add_source(path, identity, name.to_owned(), false, input)?;
            self.modules[id].search_roots = SearchRoots::Single(index);
            self.scan(id)?;
            return Ok(Some(id));
        }
        Ok(None)
    }

    /// Check dependencies before adding a provider to the graph. In particular
    /// an ordinary from-import can run a module __getattr__ or snapshot a
    /// mutable global. Neither may be moved across the call boundary.
    fn definitions_only(&self, package: &str, suite: ast::Suite<'_>, symbol: &str) -> bool {
        let mut context = None;
        let mut wrappers = None;
        let mut found = false;
        for stmt in suite {
            match stmt.classify() {
                ast::StmtKind::Expr(e) if e.value().is_string_literal_expr() => {}
                ast::StmtKind::Import(import) if !import.is_lazy() => {
                    for alias in import.names() {
                        match alias.name().as_str() {
                            "collections.abc" | "typing" | "re" | "contextlib" => {}
                            "textwrap" => {
                                wrappers =
                                    Some(alias.asname().as_ref().unwrap_or(&alias.name()).as_str())
                            }
                            _ => return false,
                        }
                    }
                }
                ast::StmtKind::ImportFrom(import) if !import.is_lazy() => {
                    let Some(module) = import.module().map(|id| id.as_str()) else {
                        return false;
                    };
                    if import.level() > 0 {
                        let Some(name) = resolve_import(package, import.level(), module) else {
                            return false;
                        };
                        let Some(&target) = self.by_name.get(&name) else {
                            return false;
                        };
                        let source = &self.modules[target];
                        if source.initializer_only
                            || self.may_have_getattr(target)
                            || !import.names().iter().all(|alias| {
                                match source.export(alias.name().as_str()) {
                                    Some(Binding::Definition(_)) => true,
                                    Some(Binding::Value(def)) => !self.modules[def.module]
                                        .rebound_values
                                        .contains(&def.statement),
                                    _ => false,
                                }
                            })
                        {
                            return false;
                        }
                    } else {
                        for alias in import.names() {
                            match (module, alias.name().as_str()) {
                                ("__future__", "annotations") => {}
                                ("contextlib", "contextmanager") => {
                                    context = Some(
                                        alias.asname().as_ref().unwrap_or(&alias.name()).as_str(),
                                    )
                                }
                                _ => return false,
                            }
                        }
                    }
                }
                ast::StmtKind::FunctionDef(f)
                    if plain_function(f, None) && f.name().as_str() != "__getattr__" =>
                {
                    found |= f.name().as_str() == symbol;
                }
                ast::StmtKind::ClassDef(c)
                    if c.decorator_list().is_empty() && c.type_params().is_none() =>
                {
                    if let Some(args) = &c.arguments()
                        && (!args.keywords().is_empty()
                            || !(args.args().is_empty()
                                || matches!(args.args().as_array(),Some([arg]) if arg.is_attribute_expr())))
                    {
                        return false;
                    }
                    if let Some(args) = &c.arguments()
                        && let Some([ast::ExprKind::Attribute(base)]) = args
                            .args()
                            .as_array()
                            .map(|nodes| nodes.map(|node| node.classify()))
                        && (base.attr().as_str() != "TextWrapper"
                            || wrappers.is_none()
                            || base.value().as_name_expr().map(|name| name.id()) != wrappers)
                    {
                        return false;
                    }
                    if !c.body().iter().all(|item| match item.classify() {
                        ast::StmtKind::Pass(_) => true,
                        ast::StmtKind::Expr(e) => e.value().is_string_literal_expr(),
                        // A simple annotation has no eager evaluation on
                        // Python 3.14 and does not assign a class value.
                        ast::StmtKind::AnnAssign(field) => {
                            field.value().is_none()
                                && field
                                    .target()
                                    .as_name_expr()
                                    .is_some_and(|n| !n.id().starts_with("__"))
                        }
                        ast::StmtKind::FunctionDef(f) => plain_function(f, context),
                        _ => false,
                    }) {
                        return false;
                    }
                    found |= c.name().as_str() == symbol;
                }
                _ => return false,
            }
        }
        found
    }
}

fn plain_function(f: ast::StmtFunctionDef<'_>, context: Option<&str>) -> bool {
    f.type_params().is_none()
        && inert_defaults(f.parameters())
        && match f.decorator_list() {
            items0 if let Some([]) = items0.as_array() => true,
            items0 if let Some([decorator]) = items0.as_array() => {
                context.is_some()
                    && decorator.expression().as_name_expr().map(|name| name.id()) == context
            }
            _ => false,
        }
}

/// Record a negative import search at the actual statement. The loader
/// tracks every failed path for incremental builds. An existing package
/// whose child or attribute is unavailable is not proof of absence.
impl Loader<'_> {
    fn protected_import(&mut self, id: ModuleId, body: ast::Suite<'_>) {
        let Some(statement) = body.first() else {
            return;
        };
        let (path, site) = match statement.classify() {
            ast::StmtKind::Import(s) if !s.is_lazy() => {
                let Some(first) = s.names().first() else {
                    return;
                };
                // Match the exact alias checked by the diagnostic engine,
                // including any local spelling, not the entire statement.
                (first.name().as_str(), first.range())
            }
            ast::StmtKind::ImportFrom(s) if s.level() == 0 && !s.is_lazy() => {
                let Some(parent) = &s.module() else { return };
                (parent.as_str(), parent.range())
            }
            _ => return,
        };
        let root = path.split('.').next().unwrap();
        if self.missing_top_level(root) {
            self.modules[id]
                .absent_imports
                .insert(statement.range(), (root.to_owned(), site));
        }
    }

    pub(super) fn absent_type_provider(
        &mut self,
        id: ModuleId,
        module: &str,
        alias: &str,
        site: TextRange,
    ) {
        let root = module.split('.').next().unwrap();
        if !self.modules[id].bindings.contains_key(alias)
            && self.modules[id]
                .absent_imports
                .values()
                .any(|(name, _)| name == root)
        {
            self.modules[id]
                .absent_types
                .insert(alias.to_owned(), (root.to_owned(), site));
        }
    }
}

impl SourceGraph {
    /// Keep diagnostics for every import except the one with a known
    /// runtime failure and the corresponding type-only declaration.
    pub(crate) fn missing_import<'a>(
        &'a self,
        module: ModuleId,
        statement: ast::Stmt<'_>,
    ) -> Option<&'a str> {
        let (root, site) = self.modules[module]
            .absent_imports
            .get(&statement.range())?;
        self.checked_diagnostics.borrow_mut()[module].push(CheckedDiagnostic::CaughtImport(*site));
        Some(root)
    }

    /// A postponed return union can name an optional library imported
    /// only for checking. Select the remaining alternatives only in the
    /// function that actually guards the missing provider. Other return
    /// sites must still satisfy the checked signature.
    pub(crate) fn unavailable_return_arm(
        &self,
        module: ModuleId,
        function: ast::StmtFunctionDef<'_>,
        arm: ast::Expr<'_>,
    ) -> bool {
        let source = &self.modules[module];
        if source.absent_types.is_empty() {
            return false;
        }
        let parsed;
        let arm = if let ast::ExprKind::StringLiteral(s) = arm.classify() {
            let Ok(tree) = ruff_python_parser::parse_expression(s.value().to_str()) else {
                return false;
            };
            parsed = tree;
            parsed.expr()
        } else {
            arm
        };
        let Some(name) = namespace_root(arm).as_name_expr() else {
            return false;
        };
        let Some((root, site)) = source.absent_types.get(name.id()) else {
            return false;
        };
        if source.type_bindings.contains_key(name.id())
            || !source.absent_imports.iter().any(|(range, (missing, _))| {
                missing == root && function.range().contains_range(*range)
            })
        {
            return false;
        }
        self.checked_diagnostics.borrow_mut()[module].push(CheckedDiagnostic::CaughtImport(*site));
        true
    }
}
