//! Scalar contracts at module initialization, before either native representation is selected.

use super::execution::ExecutionIntrinsic;
use super::{ScalarMatch, Session, concrete_scalar};
use crate::frontend::phase::{Diagnostic, Kind};
use ruff_python_ast::helpers::Truthiness;
use ruff_python_ast::{Expr, ExprCall, Stmt, StmtFunctionDef};
use ruff_text_size::{Ranged, TextRange, TextSize};
use std::{collections::HashMap, path::Path};
use ty_python_core::FileScopeId;
use ty_python_core::definition::{Definition, DefinitionKind};
use ty_python_core::reachability_constraints::ScopedReachabilityConstraintId;
use ty_python_semantic::{Db, HasType, SemanticModel, types::Type};

/// Result of following the reached module prefix with one set of import bindings.
pub(crate) struct InitializerCheck {
    pub(crate) error: Option<Diagnostic>,
    pub(crate) read_import_binding: bool,
    /// First non-passive function body known to start on this initializer.
    pub(super) entered_function: Option<(usize, TextRange)>,
}

impl InitializerCheck {
    pub(crate) fn fixed_error(&self) -> Option<&Diagnostic> {
        self.error
            .as_ref()
            .filter(|error| error.kind != Kind::RegisteredInitializer)
    }
}

/// Search-path discovery alone cannot prove a call reaches a bootstrap, frozen
/// or native provider's Python shadow. It can already be present in sys.modules.
pub(crate) fn unambiguous_file_module(name: &str) -> bool {
    name != "__main__"
        && imre_ast::providers::provider(name).is_none()
        && !imre_ast::providers::is_frozen(name, || true)
}

/// These statements cannot run application code or modify another module's namespace.
fn passive(stmt: &Stmt) -> bool {
    match stmt {
        Stmt::FunctionDef(f) => passive_declaration(f),
        Stmt::ClassDef(class) => {
            class.arguments.is_none()
                && class.type_params.is_none()
                && class.decorator_list.is_empty()
                && after_docstring(&class.body).iter().all(inert_declaration)
        }
        Stmt::Assign(a) => {
            a.targets.iter().all(Expr::is_name_expr) && crate::modules::inert_literal(&a.value)
        }
        Stmt::Expr(e) => e.value.is_literal_expr(),
        Stmt::If(guard) => {
            guard.test.is_literal_expr()
                && guard.elif_else_clauses.is_empty()
                && matches!(
                    Truthiness::from_expr(&guard.test, |_| false),
                    Truthiness::Falsey | Truthiness::False | Truthiness::None
                )
        }
        Stmt::Pass(_) => true,
        _ => false,
    }
}

pub(crate) fn inert_declaration(statement: &Stmt) -> bool {
    matches!(
        statement,
        Stmt::FunctionDef(_) | Stmt::Pass(_) | Stmt::Expr(_)
    ) && passive(statement)
}

fn passive_declaration(function: &StmtFunctionDef) -> bool {
    function.decorator_list.is_empty()
        && function.type_params.is_none()
        && function
            .parameters
            .iter_non_variadic_params()
            .all(|p| p.default.as_deref().is_none_or(Expr::is_literal_expr))
}

/// Can this loaded definition run without invoking application code on literal arguments?
pub(crate) fn passive_function(function: &StmtFunctionDef) -> bool {
    passive_function_return(function, |value| value.is_literal_expr().then_some(())).is_some()
}

/// Resolve the first return using the operands available to this caller. An empty
/// result denotes an implicit or bare return. An open operand ends the proof.
pub(super) fn passive_function_return<T>(
    function: &StmtFunctionDef,
    operand: impl Fn(&Expr) -> Option<T>,
) -> Option<Option<(TextRange, T)>> {
    if !passive_declaration(function) {
        return None;
    }
    let mut first_return = None;
    for statement in &function.body {
        match statement {
            Stmt::Return(ret) => {
                let value = match &ret.value {
                    Some(value) => Some((value.range(), operand(value)?)),
                    None => None,
                };
                first_return.get_or_insert(value);
            }
            Stmt::Pass(_) | Stmt::Expr(_) | Stmt::If(_) if passive(statement) => {}
            _ => return None,
        }
    }
    Some(first_return.flatten())
}

fn after_docstring(body: &[Stmt]) -> &[Stmt] {
    let skip = body
        .first()
        .is_some_and(ruff_python_ast::helpers::is_docstring_stmt);
    &body[usize::from(skip)..]
}

/// The module selected for this import and its ownership of application signatures.
#[derive(Clone, Copy)]
pub(super) struct InitializerSource<'a> {
    pub(super) module: crate::modules::ModuleId,
    pub(super) path: &'a Path,
    pub(super) declares_signatures: bool,
    pub(super) native: Option<(crate::modules::ModuleId, &'a Diagnostic)>,
}

impl<'a> InitializerSource<'a> {
    fn application((module, path): (usize, &'a Path)) -> Self {
        Self {
            module,
            path,
            declares_signatures: true,
            native: None,
        }
    }
}

struct InitializerStatement<'a, 'db> {
    source: (usize, &'a Path),
    parsed: &'a ruff_db::parsed::ParsedModuleRef,
    model: &'a SemanticModel<'db>,
    stmt: &'a Stmt,
    guard_start: TextSize,
    imports: &'a [(TextRange, InitializerSource<'a>, Option<Definition<'db>>)],
    progress: &'a HashMap<usize, Option<TextSize>>,
    entered_function: &'a std::cell::Cell<Option<(usize, TextRange)>>,
    allow_output: bool,
}

impl Session {
    /// Check whether every possible result already has a fixed source operand.
    pub(crate) fn returns_fixed_operand(
        &self,
        module: usize,
        function: &StmtFunctionDef,
        fixed_call: impl Fn(TextRange) -> bool,
    ) -> bool {
        let Some(value) = function
            .body
            .last()
            .and_then(Stmt::as_return_stmt)
            .and_then(|ret| ret.value.as_deref())
        else {
            return false;
        };
        if fixed_call(value.range()) {
            return super::explicit_returns(function).into_iter().all(|ret| {
                ret.value.as_deref().is_some_and(|operand| {
                    operand.range() == value.range() || fixed_call(operand.range())
                })
            });
        }
        if function.body.len() != 1 || !passive_declaration(function) {
            return false;
        }
        let file = self.files[module];
        self.parameter_read(file, &self.parsed(file), value)
            .is_some_and(|parameter| function.parameters.range().contains_range(parameter))
    }

    /// Find the guarded statement and the start of its proven normal path.
    /// Dormant scalar checks can still inspect the statement. Reached checks
    /// require every intervening guard to be both passive and proven true.
    pub(crate) fn guarded_call_statement<'a>(
        &self,
        module: usize,
        mut stmt: &'a Stmt,
    ) -> (&'a Stmt, TextSize) {
        let model = SemanticModel::new(&self.db, self.db.program_file(self.files[module]));
        let mut first_conditional = None;
        while let Stmt::If(guard) = stmt {
            let [body] = guard.body.as_slice() else {
                break;
            };
            let passive_test = guard.test.is_literal_expr()
                || guard.test.as_compare_expr().is_some_and(|test| {
                    test.operands.iter().all(Expr::is_literal_expr)
                        && test.ops.iter().all(|op| {
                            matches!(
                                op,
                                ruff_python_ast::CmpOp::Eq
                                    | ruff_python_ast::CmpOp::NotEq
                                    | ruff_python_ast::CmpOp::Is
                                    | ruff_python_ast::CmpOp::IsNot
                            )
                        })
                });
            if !passive_test || !guard.elif_else_clauses.is_empty() {
                break;
            }
            if first_conditional.is_none()
                && guard.test.inferred_type(&model) != Some(Type::bool_literal(true))
            {
                first_conditional = Some(stmt.start());
            }
            stmt = body;
        }
        (stmt, first_conditional.unwrap_or_else(|| stmt.start()))
    }

    pub(super) fn empty_initializer(&self, module: usize) -> bool {
        after_docstring(self.parsed(self.files[module]).suite())
            .iter()
            .all(Stmt::is_pass_stmt)
    }

    /// Follow the selected initializer only while its imported sources, callable and
    /// operand evaluations are known. A registered module can still lose to sys.modules.
    pub(crate) fn initializer_call_error<'a>(
        &self,
        entry: (usize, &'a Path),
        runs_as_main: bool,
        application_module: impl Fn(&str) -> Option<(usize, &'a Path)>,
    ) -> InitializerCheck {
        self.checked_initializer_calls(
            entry,
            runs_as_main,
            |name| application_module(name).map(InitializerSource::application),
            None,
        )
    }

    pub(super) fn checked_initializer_calls<'a>(
        &self,
        entry: (usize, &'a Path),
        runs_as_main: bool,
        selected_module: impl Fn(&str) -> Option<InitializerSource<'a>>,
        captures: Option<&mut super::execution::CapturedImports>,
    ) -> InitializerCheck {
        self.initializer_calls(entry, runs_as_main, selected_module, captures, false)
    }

    /// Follow simple output only when selecting a static contract diagnostic. It may
    /// have effects, so this pass must never provide captured import bindings.
    pub(super) fn initializer_contract_after_output<'a>(
        &self,
        entry: (usize, &'a Path),
        runs_as_main: bool,
        selected_module: impl Fn(&str) -> Option<InitializerSource<'a>>,
    ) -> InitializerCheck {
        self.initializer_calls(entry, runs_as_main, selected_module, None, true)
    }

    fn initializer_calls<'a>(
        &self,
        entry: (usize, &'a Path),
        runs_as_main: bool,
        selected_module: impl Fn(&str) -> Option<InitializerSource<'a>>,
        captures: Option<&mut super::execution::CapturedImports>,
        allow_output: bool,
    ) -> InitializerCheck {
        // These semantic queries establish a diagnostic. Only native lowering's
        // layout queries should retain a hint session for subsequent compilations.
        let hints = self.hint_reads.get();
        let read_import_binding = std::cell::Cell::new(false);
        let entered_function = std::cell::Cell::new(None);
        let error = self.reached_initializer_error(
            entry,
            captures,
            &entered_function,
            allow_output,
            |name| {
                read_import_binding.set(true);
                if name == "__main__" {
                    runs_as_main.then(|| InitializerSource::application(entry))
                } else {
                    selected_module(name)
                }
            },
        );
        self.hint_reads.set(hints);
        InitializerCheck {
            error,
            read_import_binding: read_import_binding.get(),
            entered_function: entered_function.get(),
        }
    }

    fn reached_initializer_error<'a>(
        &self,
        entry: (usize, &'a Path),
        mut captures: Option<&mut super::execution::CapturedImports>,
        entered_function: &std::cell::Cell<Option<(usize, TextRange)>>,
        allow_output: bool,
        selected_module: impl Fn(&str) -> Option<InitializerSource<'a>>,
    ) -> Option<Diagnostic> {
        // A suspended initializer exposes the declarations preceding its import.
        // Once it completes, all of its final declarations may be read.
        let mut progress = HashMap::from([(entry.0, Some(TextSize::default()))]);
        let mut pending = vec![(
            InitializerSource::application(entry),
            0,
            Vec::new(),
            None::<(InitializerSource, usize)>,
        )];
        'initializers: while let Some((source, mut start, mut imports, binding)) = pending.pop() {
            let InitializerSource { module, path, .. } = source;
            let file = self.files[module];
            let parsed = self.parsed(file);
            let model = SemanticModel::new(&self.db, self.db.program_file(file));
            let suite = after_docstring(parsed.suite());
            let mut member = 0;
            if let Some((owner, loaded)) = binding {
                let stmt = &suite[start - 1];
                if let Stmt::Import(import) = stmt {
                    if loaded + 1 < import.names.len() {
                        start -= 1;
                        member = loaded + 1;
                    }
                    imports.push((import.names[loaded].range(), owner, None));
                } else {
                    let import = stmt.as_import_from_stmt()?;
                    let file = self.files[owner.module];
                    let index =
                        ty_python_core::semantic_index(&self.db, self.db.program_file(file));
                    // A from-import can query __path__ or a missing member during initialization.
                    if index
                        .place_table(FileScopeId::global())
                        .symbol_id("__getattr__")
                        .is_some()
                    {
                        return None;
                    }
                    let first = imports.len();
                    for alias in &import.names {
                        let binding = self.initialized_member(
                            owner.module,
                            alias.name.as_str(),
                            progress[&owner.module],
                        )?;
                        imports.push((alias.range(), owner, Some(binding)));
                    }
                    if owner.declares_signatures
                        && let Some(captures) = captures.as_deref_mut()
                    {
                        self.capture_function_sources(
                            &imports[first..],
                            (owner.module, owner.path),
                            &mut captures.entry(module).or_default().functions,
                        );
                    }
                }
            }
            for (i, stmt) in suite.iter().enumerate().skip(start) {
                progress.insert(module, Some(stmt.start()));
                // The builtin namespace is resident when Python starts. Importing it
                // in a passive prefix cannot execute an application's module body.
                if let Stmt::Import(import) = stmt
                    && import
                        .names
                        .iter()
                        .all(|alias| alias.name.as_str() == "builtins")
                    && model
                        .resolve_module(Some("builtins"), 0)
                        .and_then(|m| m.file(&self.db))
                        .is_some_and(|file| file.path(&self.db).is_vendored_path())
                {
                    continue;
                }
                if let Some(owner) =
                    self.initializer_import(stmt, member, &model, entry.0, &selected_module)
                {
                    pending.push((source, i + 1, imports, Some((owner, member))));
                    if let std::collections::hash_map::Entry::Vacant(slot) =
                        progress.entry(owner.module)
                    {
                        slot.insert(Some(TextSize::default()));
                        if let Some(captures) = captures.as_deref_mut() {
                            let file = self.db.program_file(self.files[owner.module]);
                            let index = ty_python_core::semantic_index(&self.db, file);
                            if index
                                .use_def_map(&self.db, FileScopeId::global())
                                .end_of_scope_reachability()
                                == ScopedReachabilityConstraintId::ALWAYS_FALSE
                            {
                                // Every importer on the stack is waiting for this fresh import.
                                for (parent, _, _, _) in &pending {
                                    captures.entry(parent.module).or_default().stop =
                                        progress[&parent.module];
                                }
                            }
                        }
                        pending.push((owner, 0, Vec::new(), None));
                    }
                    continue 'initializers;
                }
                // Imported providers participate in import order. Their own call
                // contracts do not belong to the application being checked.
                if !source.declares_signatures {
                    if passive(stmt) {
                        continue;
                    }
                    return None;
                }
                if let Some(stmt) = stmt.as_expr_stmt()
                    && let Some(error) =
                        self.external_source_execution((module, path), &parsed, &model, &stmt.value)
                {
                    return Some(error.classified(Kind::ExecutionOperand(module)));
                }
                let (body, guard_start) = self.guarded_call_statement(module, stmt);
                let statement = InitializerStatement {
                    source: (module, path),
                    parsed: &parsed,
                    model: &model,
                    stmt,
                    guard_start,
                    imports: &imports,
                    progress: &progress,
                    entered_function,
                    allow_output,
                };
                let call = match stmt {
                    Stmt::For(loop_) if !loop_.is_async => loop_.iter.as_call_expr(),
                    _ => match body {
                        Stmt::Expr(stmt) => stmt.value.as_call_expr(),
                        Stmt::Assign(stmt) => stmt.value.as_call_expr(),
                        _ => None,
                    },
                };
                if let Some(call) = call {
                    match self.initializer_call(&statement, call, stmt.is_for_stmt(), false) {
                        Some(Err(error)) => return Some(error),
                        Some(Ok(_)) if stmt.is_expr_stmt() => continue,
                        _ => {}
                    }
                }
                if allow_output
                    && let Stmt::Assign(assign) = stmt
                    && assign.targets.iter().all(Expr::is_name_expr)
                    && let Expr::Subscript(lookup) = assign.value.as_ref()
                    && matches!(lookup.value.as_ref(), Expr::Dict(_) | Expr::Name(_))
                    && let Some(input) = lookup.slice.as_call_expr()
                    && input.arguments.is_empty()
                    && input.func.inferred_type(&model).is_some_and(|ty| {
                        super::select_stdlib_function(&model, ty, "builtins", |function| {
                            (function.name.as_str() == "input").then_some(())
                        })
                        .is_some()
                    })
                {
                    continue;
                }
                if allow_output
                    && let Stmt::Assign(assign) = stmt
                    && assign.targets.iter().all(Expr::is_name_expr)
                    && let Expr::Dict(mapping) = assign.value.as_ref()
                    && mapping.items.iter().all(|item| {
                        item.key.as_ref().is_some_and(Expr::is_literal_expr)
                            && item.value.is_name_expr()
                            && self.reaching_binding(module, &item.value).is_some()
                    })
                {
                    continue;
                }
                // Copying a function bound on this passive prefix does not invoke it.
                // A builtin source callable has no declaration in this module.
                // Resolve subsequent calls at their own load, after any redefinition.
                if let Stmt::Assign(assign) = stmt
                    && assign.targets.iter().all(Expr::is_name_expr)
                    && assign.value.is_name_expr()
                    && (ExecutionIntrinsic::resolve(&model, &assign.value).is_some()
                        || self
                            .copied_name_binding(module, &parsed, &assign.value)
                            .is_some_and(|def| {
                                matches!(
                                    def.kind(&self.db),
                                    DefinitionKind::Function(_) | DefinitionKind::ImportFrom(_)
                                )
                            }))
                {
                    continue;
                }
                if !passive(stmt) {
                    return None;
                }
            }
            progress.insert(module, None);
        }
        None
    }

    fn copied_name_binding(
        &self,
        module: usize,
        parsed: &ruff_db::parsed::ParsedModuleRef,
        value: &Expr,
    ) -> Option<Definition<'_>> {
        let original = super::execution::assigned_value(
            &self.db,
            self.files[module],
            parsed,
            value,
            Expr::is_name_expr,
        )?;
        self.reaching_binding(module, original)
    }

    fn initializer_import<'a>(
        &self,
        stmt: &Stmt,
        member: usize,
        model: &SemanticModel<'_>,
        entry: usize,
        selected_module: &impl Fn(&str) -> Option<InitializerSource<'a>>,
    ) -> Option<InitializerSource<'a>> {
        let name = match stmt {
            Stmt::Import(import) if !import.is_lazy => import.names.get(member)?.name.as_str(),
            Stmt::ImportFrom(import) if !import.is_lazy && import.level == 0 => {
                import.module.as_ref()?.as_str()
            }
            _ => return None,
        };
        if name == "__main__" {
            return selected_module(name).filter(|source| source.module == entry);
        }
        // A package can execute parent initialization. A preloaded provider may already
        // occupy sys.modules even when search-path discovery found a Python file.
        if name.contains('.') || !unambiguous_file_module(name) {
            return None;
        }
        // Importing the launcher by its file name creates a new namespace.
        let source = selected_module(name).filter(|source| source.module != entry)?;
        let owner = model.resolve_module(Some(name), 0)?;
        (self.files[source.module] == owner.file(&self.db)?
            && source.path.extension().is_some_and(|ext| ext == "py")
            && (source.path.file_stem().is_some_and(|s| s == name)
                || owner.kind(&self.db).is_package()))
        .then_some(source)
    }

    fn capture_function_sources(
        &self,
        bindings: &[(TextRange, InitializerSource<'_>, Option<Definition<'_>>)],
        owner: (usize, &Path),
        captures: &mut super::execution::FunctionImports,
    ) {
        let file = self.files[owner.0];
        let parsed = self.parsed(file);
        let model = SemanticModel::new(&self.db, self.db.program_file(file));
        for &(site, _, binding) in bindings {
            let Some(binding) = binding else { continue };
            let DefinitionKind::Function(definition) = binding.kind(&self.db) else {
                continue;
            };
            let function = definition.node(&parsed);
            if !function.is_async && function.decorator_list.is_empty() {
                let source = self
                    .is_generator_definition(owner.0, function)
                    .then(|| self.generator_execution_error(owner, &parsed, &model, function))
                    .flatten();
                captures.insert(site, (owner.0, source));
            }
        }
    }

    /// An error belongs to the first failing invocation. An effect-free return resumes the
    /// enclosing argument list. An unknown outcome stops this initializer proof.
    fn initializer_call<'db>(
        &'db self,
        site: &InitializerStatement<'_, 'db>,
        call: &ExprCall,
        iterated: bool,
        nested: bool,
    ) -> Option<Result<Type<'db>, Diagnostic>> {
        let (module, path) = site.source;
        let (parsed, model, stmt) = (site.parsed, site.model, site.stmt);
        let file = self.files[module];
        let (name, attr) = match call.func.as_ref() {
            name @ Expr::Name(_) => (name, None),
            Expr::Attribute(attr) if !attr.attr.starts_with("__") => {
                (&*attr.value, Some(attr.attr.as_str()))
            }
            _ => return None,
        };
        let binding = self.reaching_binding(module, name);
        let loaded = (attr.is_none() || site.allow_output)
            && (binding.is_some()
                || name.as_name_expr().is_some_and(|n| {
                    (imre_ast::providers::BUILTIN_FUNCTIONS.contains(&n.id.as_str())
                        || imre_ast::providers::BUILTIN_TYPES.contains(&n.id.as_str()))
                        && self.is_unbound_module_read(module, name)
                }));
        let mut actuals = Vec::new();
        for argument in imre_ast::evaluated_arguments(&call.arguments) {
            if argument.is_variadic() {
                return None;
            }
            let value = argument.value();
            if site.allow_output
                && value.is_name_expr()
                && self.reaching_binding(module, value).is_some()
            {
                actuals.push(value.inferred_type(model).unwrap_or_else(Type::unknown));
                continue;
            }
            if let Some(origin) =
                super::execution::assigned_value(&self.db, file, parsed, value, Expr::is_name_expr)
                && (origin.is_literal_expr() || crate::modules::inert_literal(value))
            {
                actuals.push(origin.inferred_type(model).unwrap_or_else(Type::unknown));
            } else {
                if !loaded || iterated {
                    return None;
                }
                let required = if site.guard_start != stmt.start()
                    && value.as_call_expr().is_some_and(|nested| {
                        nested.func.inferred_type(model) == Some(Type::unknown())
                    }) {
                    site.guard_start
                } else {
                    stmt.start()
                };
                if !self.unconditional_module_operand(module, required, value.range()) {
                    // Dormant source retains its existing positional contracts, without a returned value.
                    let nested = call
                        .arguments
                        .args
                        .iter()
                        .find(|arg| !arg.is_literal_expr())?
                        .as_call_expr()?;
                    return self
                        .initializer_call(site, nested, false, true)?
                        .err()
                        .map(Err);
                }
                // Reading an attribute first evaluates its receiver. A failing call
                // there precedes the descriptor; its result cannot stand for the attribute.
                let mut receiver = value;
                while let Expr::Attribute(attribute) = receiver {
                    receiver = &attribute.value;
                }
                match self.initializer_call(site, receiver.as_call_expr()?, false, true)? {
                    Ok(actual) if value.is_call_expr() => actuals.push(actual),
                    Ok(_) => return None,
                    error @ Err(_) => return Some(error),
                }
            }
        }
        if site.allow_output
            && !iterated
            && binding.is_none()
            && attr.is_none()
            && self.literal_print(model, call)
        {
            return Some(Ok(Type::none(&self.db, &model.program_environment())));
        }
        let mut binding = binding.filter(|binding| binding.file(&self.db) == file)?;
        if attr.is_none()
            && let DefinitionKind::Assignment(copy) = binding.kind(&self.db)
            && copy.unpack().is_none()
        {
            binding = self.copied_name_binding(module, parsed, copy.value(parsed))?;
        }
        let imported = |range| site.imports.iter().find(|(site, _, _)| *site == range);
        let (def, source) = match (binding.kind(&self.db), attr) {
            (DefinitionKind::Function(_), None) => {
                (binding, InitializerSource::application(site.source))
            }
            (DefinitionKind::Import(import), Some(attr)) => {
                let &(_, owner, _) = imported(import.alias(parsed).range())?;
                (
                    self.initialized_member(owner.module, attr, site.progress[&owner.module])?,
                    owner,
                )
            }
            (DefinitionKind::ImportFrom(import), None) => {
                let &(_, owner, binding) = imported(import.alias(parsed).range())?;
                (binding?, owner)
            }
            _ => return None,
        };
        let owner_module = source.module;
        let DefinitionKind::Function(function) = def.kind(&self.db) else {
            return None;
        };
        let owner = def.file(&self.db);
        let owner_ast = self.parsed(owner);
        let function = function.node(&owner_ast);
        if !function.decorator_list.is_empty() || function.type_params.is_some() {
            return None;
        }
        let generator = || self.indexed_generator(owner, function);
        if iterated && (owner == file || function.is_async || !generator()?) {
            return None;
        }
        let bound = crate::frontend::bind_source_arguments(call, &function.parameters)?;
        if !source.declares_signatures {
            if bound.missing.is_some() {
                return None;
            }
            if !iterated
                && !function.is_async
                && function.returns.is_some()
                && self.unconditional_module_operand(module, site.guard_start, call.range())
            {
                let index = ty_python_core::semantic_index(&self.db, self.db.program_file(owner));
                let scope = index
                    .try_node_scope(ty_python_core::scope::NodeWithScopeRef::Function(function))?;
                if scope.is_generator_function(index) {
                    return None;
                }
                // This import and invocation selected one definition in its physical module.
                let checked = super::CheckedFile::new(
                    &self.db,
                    owner,
                    &[][..],
                    &[][..],
                    super::FileChecks::DeclaredSignatures,
                    false,
                    self.explicit_check,
                    None,
                    None,
                    &[scope][..],
                );
                let error = super::file_errors(&self.db, checked).first()?;
                // A call in the callee can exit before its checked return is evaluated.
                if let Some(Stmt::Expr(first)) = after_docstring(&function.body).first()
                    && error
                        .range
                        .is_some_and(|range| first.end() <= range.start())
                    && let Some(call) = first.value.as_call_expr()
                    && imre_ast::evaluated_arguments(&call.arguments)
                        .all(|arg| !arg.is_variadic() && arg.value().is_literal_expr())
                    && let Some(name) = call.func.as_name_expr()
                    && self.function_reads_global(owner_module, function, &name.id)
                    && site.progress.get(&owner_module) == Some(&None)
                    && let Some(target) =
                        self.initialized_member(owner_module, name.id.as_str(), None)
                    && let DefinitionKind::Function(target) = target.kind(&self.db)
                    && self.nonreturning_function(owner_module, target.node(&owner_ast))
                {
                    return None;
                }
                return Some(Err(Diagnostic::plain(error.rendered.clone())
                    .classified(Kind::RegisteredInitializer)));
            }
            return None;
        }
        let owner_model = SemanticModel::new(&self.db, self.db.program_file(owner));
        let reached = std::cell::LazyCell::new(|| {
            self.unconditional_module_operand(module, site.guard_start, call.range())
        });
        let supplied = bound.supplied.iter().zip(actuals.iter().copied());
        if site.allow_output && nested && owner == file && !function.is_async
            && let Some((Stmt::Return(ret), prefix)) = after_docstring(&function.body).split_last()
                && !prefix.is_empty()
                && prefix.iter().all(|stmt| matches!(stmt, Stmt::Assign(assign)
                    if assign.targets.iter().all(|target| matches!(target, Expr::Attribute(_) | Expr::Subscript(_)))
                    && assign.value.is_name_expr()))
                && let Some(value) = ret.value.as_deref()
                && let Some(parameter) = self.parameter_read(owner, &owner_ast, value)
                && let Some((_, actual)) = supplied.clone().find(|((p, _), _)| p.name().range() == parameter)
        {
            return Some(Ok(actual));
        }
        // Fixed lowering already checks an incomplete call in operand order. Leave its
        // earlier diagnostics in place before reporting that call on a registered entry.
        let kind = if bound.missing.is_some() {
            Kind::RegisteredInitializer
        } else {
            Kind::DeclaredArgument
        };
        for ((p, value), actual) in supplied.clone() {
            if let Some(annotation) = p.parameter.annotation.as_deref()
                && let Some(expected) = p.parameter.inferred_type(&owner_model)
                && !Session::written_scalar_union_accepts(&owner_model, annotation, actual)
                && let Some(error) =
                    Session::scalar_contract_error(model, expected, value, actual, || {
                        bound.missing.is_none() && *reached
                    })
                && !Self::sign_argument(&owner_model, function, p.name().as_str(), expected, actual)
            {
                return Some(Err(error.classified(kind).with_path(path)));
            }
        }
        if let Some(parameter) = bound.missing {
            if function.returns.is_none()
                && !function.parameters.iter().any(|p| p.annotation().is_some())
            {
                return None;
            }
            let text = ruff_db::source::source_text(&self.db, file);
            let error =
                crate::frontend::missing_required_argument(text.as_str(), call, parameter.name());
            return Some(Err(error.classified(kind).with_path(path)));
        }
        if !iterated
            && !function.is_async
            && let Some(ret) = passive_function_return(function, |operand| {
                if operand.is_literal_expr() {
                    return operand.inferred_type(&owner_model);
                }
                let parameter = self.parameter_read(owner, &owner_ast, operand)?;
                let (_, actual) = supplied
                    .clone()
                    .find(|((p, _), _)| p.name().range() == parameter)?;
                self.unconditional_module_operand(module, stmt.start(), call.range())
                    .then_some(actual)
            })
            && !generator()?
        {
            let (returned, value) = ret.unzip();
            let value =
                value.unwrap_or_else(|| Type::none(&self.db, &owner_model.program_environment()));
            // A returned literal can still fail the function's declared return contract.
            if let Some(annotation) = &function.returns {
                let expected = super::annotation_type(&self.db, &owner_model, annotation)?;
                if let Some((id, native)) = source.native
                    && let Some((operand, report)) =
                        native.declared_return(id, source.path, annotation.range())
                    && returned == Some(operand)
                    && !value.is_unknown()
                    && !super::OperandTypes::accepts_type(&owner_model, value, expected)
                    && *reached
                {
                    return Some(Err(report.clone()));
                }
                if !value.is_assignable_to(&self.db, &owner_model.program_environment(), expected) {
                    return None;
                }
            }
            return Some(Ok(value));
        }
        if site.allow_output
            && owner == file
            && !iterated
            && !function.is_async
            && function.returns.is_none()
            && matches!(after_docstring(&function.body), [Stmt::Expr(expr)] if expr.value.as_call_expr().is_some_and(|call| self.literal_print(&owner_model, call)))
        {
            return Some(Ok(Type::none(&self.db, &owner_model.program_environment())));
        }
        if !iterated && !function.is_async && !generator()? && *reached {
            site.entered_function
                .set(Some((owner_module, function.range())));
        }
        // Read the body only after the real initializer and its passive arguments have
        // selected this function. Literal guards above are also checked for scalar contracts.
        if owner == file || function.is_async {
            return None;
        }
        let source = (
            owner_module,
            owner.path(&self.db).as_system_path()?.as_std_path(),
        );
        let error = match stmt {
            Stmt::For(_) => {
                self.generator_execution_error(source, &owner_ast, &owner_model, function)?
                    .report
            }
            Stmt::Assign(_) | Stmt::Expr(_) => {
                let first = after_docstring(&function.body)
                    .iter()
                    .find(|stmt| !passive(stmt))?;
                let expression = match first {
                    Stmt::Expr(stmt) => &*stmt.value,
                    Stmt::Assign(stmt) => &*stmt.value,
                    Stmt::Return(stmt) => stmt.value.as_deref()?,
                    _ => return None,
                };
                let execution =
                    self.external_source_execution(source, &owner_ast, &owner_model, expression)?;
                if generator()? {
                    return None;
                }
                execution
            }
            _ => return None,
        };
        Some(Err(error.classified(Kind::RegisteredInitializer)))
    }

    fn literal_print(&self, model: &SemanticModel<'_>, call: &ExprCall) -> bool {
        call.arguments.keywords.is_empty()
            && call.arguments.args.iter().all(Expr::is_literal_expr)
            && call.func.inferred_type(model).is_some_and(|ty| {
                super::select_stdlib_function(model, ty, "builtins", |function| {
                    (function.name.as_str() == "print").then_some(())
                })
                .is_some()
            })
    }

    /// Preserve explicitly written scalar arms when ty simplifies a subtype union
    /// such as `int | bool` to `int`.
    pub(super) fn written_scalar_union_accepts<'db>(
        model: &SemanticModel<'db>,
        annotation: &Expr,
        actual: Type<'db>,
    ) -> bool {
        Self::written_union_accepts(model, annotation, actual, 0)
    }

    fn written_union_accepts<'db>(
        model: &SemanticModel<'db>,
        annotation: &Expr,
        actual: Type<'db>,
        depth: usize,
    ) -> bool {
        if depth >= 32 {
            return false;
        }
        use ruff_python_ast::Operator;
        use ty_python_semantic::types::SpecialFormType;

        if let Some(Type::TypeAlias(alias)) = annotation.inferred_type(model) {
            // Reject cyclic aliases before following their written union arms.
            if super::annotation_type(model.db(), model, annotation).is_none() {
                return false;
            }
            if let Some(accepts) = super::with_alias_value(
                model.db(),
                &model.program_environment(),
                alias,
                |_, alias_model, value, _| {
                    Self::written_union_accepts(alias_model, value, actual, depth + 1)
                },
            ) {
                return accepts;
            }
        }
        // `Number = Union[int, float]` and `Number: TypeAlias = int | float` name
        // their arms in an assignment, which ty reads as the simplified union:
        // follow the name to the arms as written.
        if let Expr::Name(name) = annotation
            && let Some(definition) = super::resolved_name_definition(
                model,
                name,
                super::ImportAliasResolution::ResolveAliases,
            )
        {
            let db = model.db();
            let parsed = ruff_db::parsed::parsed_module(db, definition.python_file(db)).load(db);
            let value = match definition.kind(db) {
                DefinitionKind::Assignment(assignment) if assignment.unpack().is_none() => {
                    Some(assignment.value(&parsed))
                }
                DefinitionKind::AnnotatedAssignment(assignment) => assignment.value(&parsed),
                _ => None,
            };
            return value.is_some_and(|value| {
                matches!(value, Expr::BinOp(_) | Expr::Subscript(_))
                    && Self::written_union_accepts(
                        &SemanticModel::new(db, definition.program_file(db)),
                        value,
                        actual,
                        depth + 1,
                    )
            });
        }
        let mut pending = match annotation {
            Expr::BinOp(union) if union.op == Operator::BitOr => {
                vec![union.left.as_ref(), union.right.as_ref()]
            }
            Expr::Subscript(union)
                if union.value.inferred_type(model)
                    == Some(Type::SpecialForm(SpecialFormType::Union)) =>
            {
                match union.slice.as_ref() {
                    Expr::Tuple(members) => members.elts.iter().collect(),
                    arm => vec![arm],
                }
            }
            _ => return false,
        };
        let db = model.db();
        let env = model.program_environment();
        let value = actual;
        let Some(actual) = Self::scalar_layout(db, &env, actual, ScalarMatch::Assignable) else {
            return false;
        };
        while let Some(arm) = pending.pop() {
            if let Expr::BinOp(part) = arm
                && part.op == Operator::BitOr
            {
                pending.extend([part.left.as_ref(), part.right.as_ref()]);
            } else if arm.is_name_expr()
                && Self::written_union_accepts(model, arm, value, depth + 1)
            {
                // An arm naming another alias contributes its own written arms.
                return true;
            } else if super::annotation_type(db, model, arm)
                .and_then(|ty| Self::scalar_layout(db, &env, ty, ScalarMatch::Exact))
                == Some(actual)
                || Self::value_scalar_class(db, &env, model, arm) == Some(actual)
            {
                return true;
            }
        }
        false
    }

    /// An arm in the value of an implicit alias is evaluated: ty reads `int` there as
    /// the class object, not as the type it names in an annotation.
    fn value_scalar_class<'db>(
        db: &'db dyn Db,
        env: &ty_python_semantic::types::ProgramEnvironment<'db>,
        model: &SemanticModel<'db>,
        arm: &Expr,
    ) -> Option<crate::ir::Type> {
        use ty_python_semantic::types::KnownClass;
        let class @ Type::ClassLiteral(_) = arm.inferred_type(model)? else {
            return None;
        };
        let definition = class.definition(db, env)?;
        [
            (KnownClass::Bool, crate::ir::Type::Bool),
            (KnownClass::Int, crate::ir::Type::Int),
            (KnownClass::Float, crate::ir::Type::Float),
            (KnownClass::Str, crate::ir::Type::Str),
            (KnownClass::Bytes, crate::ir::Type::Bytes),
        ]
        .into_iter()
        .find(|(known, _)| {
            known.to_subclass_of(db, env).definition(db, env).as_ref() == Some(&definition)
        })
        .map(|(_, layout)| layout)
    }

    fn initialized_member(
        &self,
        module: usize,
        name: &str,
        before: Option<TextSize>,
    ) -> Option<Definition<'_>> {
        // Exact modules return ordinary fields directly. Known ModuleType methods
        // are non-data descriptors; other special attributes need runtime lookup.
        if before.is_some()
            && name.starts_with("__")
            && !imre_ast::providers::MODULE_METHODS.contains(&name)
        {
            return None;
        }
        let owner = self.files[module];
        let def = self.final_module_binding(owner, name)?;
        let parsed = self.parsed(owner);
        let range = match def.kind(&self.db) {
            DefinitionKind::Function(function) => function.node(&parsed).range(),
            DefinitionKind::Class(class) => class.node(&parsed).range(),
            // A completed initializer published its final assigned value. During a cycle
            // that store may still be ahead of the import. Special attributes can run descriptors.
            DefinitionKind::Assignment(_) if before.is_none() && !name.starts_with("__") => {
                return Some(def);
            }
            _ => return None,
        };
        if before.is_some_and(|at| range.end() > at) {
            return None;
        }
        parsed
            .suite()
            .iter()
            .any(|s| s.range() == range)
            .then_some(def)
    }

    /// Match the fixed call convention for a float used only to compare with zero.
    /// A boxed call keeps the original integer, which has the same sign even when
    /// its magnitude would overflow a float. Defaults and container slots stay exact.
    pub(super) fn sign_argument<'db>(
        model: &SemanticModel<'db>,
        function: &StmtFunctionDef,
        parameter: &str,
        expected: Type<'db>,
        actual: Type<'db>,
    ) -> bool {
        let db = model.db();
        let env = model.program_environment();
        Self::scalar_layout(db, &env, expected, ScalarMatch::Exact) == Some(crate::ir::Type::Float)
            && Self::scalar_layout(db, &env, actual, ScalarMatch::Assignable)
                == Some(crate::ir::Type::Int)
            && crate::frontend::only_compares_zero(&function.body, parameter)
    }

    /// A selected call can check an evaluated scalar against its written parameter.
    /// Dormant source and widened annotations retain the semantic checker's assignability.
    pub(super) fn scalar_contract_error<'db>(
        model: &SemanticModel<'db>,
        expected: Type<'db>,
        operand: &impl Ranged,
        actual: Type<'db>,
        evaluated: impl FnOnce() -> bool,
    ) -> Option<Diagnostic> {
        let db = model.db();
        let env = model.program_environment();
        if !concrete_scalar(db, &env, expected) {
            return None;
        }
        let layout = Self::scalar_layout(db, &env, actual, ScalarMatch::Assignable);
        let expected = if actual.is_assignable_to(db, &env, expected) {
            let parameter = Self::scalar_layout(db, &env, expected, ScalarMatch::Exact)?;
            if layout? == parameter || !evaluated() {
                return None;
            }
            parameter.to_string()
        } else {
            expected.display(db, &env).to_string()
        };
        let actual = layout.map_or_else(|| actual.display(db, &env).to_string(), |t| t.to_string());
        let text = ruff_db::source::source_text(db, model.file());
        Some(Diagnostic::exact_type(
            text.as_str(),
            operand,
            expected,
            actual,
        ))
    }
}
