//! Hosts ty's real semantic analysis and Ruff's cached parser over one source snapshot.

mod class_cell;
#[cfg(test)]
mod closed_program_tests;
mod correlated_calls;
mod exact_calls;
mod execution;
#[cfg(test)]
mod incremental_tests;
mod inferred_shapes;
mod initializer_calls;
pub(crate) use initializer_calls::{
    InitializerCheck, inert_declaration, passive_function, unambiguous_file_module,
};
mod run_path;
mod shipped_exports;
mod stores;
mod tuple_displays;

use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock};

use ruff_db::diagnostic::{Diagnostic, DiagnosticId, DisplayDiagnosticConfig, Severity};
use ruff_db::files::{File, Files, system_path_to_file};
use ruff_db::parsed::ParsedModuleRef;
use ruff_db::system::{InMemorySystem, MemoryFileSystem, System, SystemPath, SystemPathBuf};
use ruff_db::vendored::VendoredFileSystem;
use ruff_python_ast::token::{TokenKind, Tokens};
use ruff_python_ast::visitor::{Visitor, walk_stmt};
use ruff_python_ast::{Expr, ExprCall, ExprRef, Stmt};
use ruff_python_parser::{Mode, lexer::lex};
use ruff_text_size::{Ranged, TextRange, TextSize};
use salsa::Setter;
use ty_python_core::program::ProgramSettings;
use ty_python_core::scope::FileScopeId;
use ty_python_core::{Program, ProgramFile};
use ty_python_semantic::dependency::DependencyMetadata;
use ty_python_semantic::lint::{LintRegistry, RuleSelection};
use ty_python_semantic::types::ide_support::ImportAliasResolution;
use ty_python_semantic::{
    AnalysisSettings, Db, HasType, SemanticModel, check_file_unwrap, default_lint_registry,
};
use ty_site_packages::PythonVersionWithSource;

static REGISTERED_BODY_RULES: LazyLock<Arc<RuleSelection>> =
    LazyLock::new(|| Arc::new(RuleSelection::from_registry(default_lint_registry())));

#[salsa::input(singleton)]
struct DiagnosticRules {
    rules: Arc<RuleSelection>,
    profile_exclusions: Arc<HashMap<String, Vec<TextRange>>>,
}

// Layout hints are optional. Abandon a growing inferred type before it exhausts the stack.
const MAX_HINT_CYCLE_ITERATIONS: u8 = 16;
struct LayoutHintLimit;

thread_local! {
    static READING_LAYOUT_HINT: Cell<bool> = const { Cell::new(false) };
}

#[salsa::db]
#[derive(Clone)]
struct Database {
    storage: salsa::Storage<Self>,
    files: Files,
    system: InMemorySystem,
    vendored: VendoredFileSystem,
    settings: ProgramSettings,
    analysis: Arc<AnalysisSettings>,
}

/// Which comprehension scopes can supply expressions to this function.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum EagerDisplays {
    Excluded,
    Allowed,
    Required,
}

/// The eager body check reads the lowering filesystem with independent diagnostic rules.
pub(crate) struct RegisteredBodyChecks(Database);

impl RegisteredBodyChecks {
    pub(crate) fn source_errors(
        &self,
        source: &Session,
        module: usize,
    ) -> Option<Vec<RegisteredSourceError>> {
        let path = source.files[module].path(&source.db);
        let file = system_path_to_file(&self.0, path.as_str()).ok()?;
        Some(self.0.registered_source_errors(file))
    }
}

/// One error from the registered body check, projected onto its physical module.
#[derive(Clone, Copy)]
pub(crate) enum RegisteredSourceError {
    Local { range: TextRange, attribute: bool },
    Unlocated(Option<TextRange>),
}

impl RegisteredSourceError {
    fn new(file: File, diagnostic: &Diagnostic) -> Self {
        match primary_range(diagnostic, file) {
            Some(range) => Self::Local {
                range,
                attribute: CheckedDiagnostic::BuiltinAttribute(range)
                    .covers(legacy_rule(diagnostic.id().as_str()), range),
            },
            None => Self::Unlocated(diagnostic.primary_span().and_then(|span| span.range())),
        }
    }

    pub(crate) fn range(self) -> Option<TextRange> {
        match self {
            Self::Local { range, .. } => Some(range),
            Self::Unlocated(range) => range,
        }
    }

    pub(crate) fn only_attributes(
        errors: &[Self],
        definition: TextRange,
        owns: impl Fn(TextRange) -> bool,
    ) -> bool {
        let mut found = false;
        for &error in errors {
            let Self::Local { range, attribute } = error else {
                return false;
            };
            if definition.intersect(range).is_some() {
                if !attribute || !owns(range) {
                    return false;
                }
                found = true;
            }
        }
        found
    }
}

impl Database {
    fn registered_source_errors(&self, file: File) -> Vec<RegisteredSourceError> {
        source_diagnostics(self, file)
            .iter()
            .filter(|diagnostic| diagnostic.severity() >= Severity::Error)
            .filter(|diagnostic| !correlated_calls::explains(self, file, diagnostic))
            .map(|diagnostic| RegisteredSourceError::new(file, diagnostic))
            .collect()
    }
}

pub(crate) enum AnnotationClass {
    Builtin(Option<crate::ir::Type>),
    Linked(usize, TextRange),
    Declaration {
        location: String,
        source: Option<ruff_db::files::FileRange>,
    },
}

/// Genuine importer and source executor identities resolved at a selected provider use.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum RegisteredImportFunction {
    ImportModule,
    BuiltinImport,
    BuiltinExec,
}

/// A project database shared by ty's checks and Ruff's cached parser.
#[derive(Clone)]
pub(crate) struct Session {
    db: Database,
    files: Vec<File>,
    /// Physical annotation providers with no runtime module or executable body.
    declarations: Vec<File>,
    /// Stub placements are part of the selected import environment, even when
    /// the physical paths of all Python winners stay the same.
    sdk_interfaces: Vec<&'static str>,
    external_loader_declarations: File,
    execution_names: File,
    tuple_spreads: Vec<HashMap<TextSize, usize>>,
    rules: Arc<RuleSelection>,
    pub(crate) root: PathBuf,
    extension_roots: Vec<PathBuf>,
    hint_reads: Cell<usize>,
    /// Module bodies with closed-world guards folded, as Imre addresses their statements.
    folded: Vec<Option<Arc<ruff_python_ast::ModModule>>>,
    /// Explicit checks can report conversions that executables perform at runtime.
    pub(crate) explicit_check: bool,
}

/// Diagnostic inputs from lowering. Only a selected graph can consume these
/// scopes. Even a ty-clean file still owes Imre's explicit source contracts.
pub(crate) struct SourceContract {
    skipped: Option<Vec<Vec<TextRange>>>,
    overloads: Vec<Vec<CheckedDiagnostic>>,
    /// Incremental lowering can retain a separate quiet inference database.
    owner: Option<Box<Session>>,
}

impl SourceContract {
    pub(crate) fn prepare(
        graph: &mut crate::modules::SourceGraph,
        cache: Option<&mut AnalysisCache>,
        fixed: bool,
    ) -> Result<Self, String> {
        let (skipped, overloads) = graph.diagnostic_scopes();
        let session = &mut graph.session;
        let owner = if let Some(cache) = cache {
            let diagnostics = if fixed {
                cache.fixed_session(session, &graph.inputs)?
            } else {
                session.closed_program_session(Some(cache), &graph.inputs)?
            };
            Some(Box::new(diagnostics.clone()))
        } else {
            if fixed {
                session.set_fixed_rules();
            } else if !session.uses_registered_body_rules() {
                session.set_closed_program_rules();
            }
            None
        };
        Ok(Self {
            skipped,
            overloads,
            owner,
        })
    }

    pub(crate) fn fixed_errors(&self, graph: &crate::modules::SourceGraph) -> Result<(), String> {
        let registered = graph.registered_source_errors.borrow();
        let remaining = (0..graph.modules.len()).filter(|id| {
            !graph.modules[*id].registered_namespace
                && (!graph.modules[*id].checks_source_contracts()
                    || !registered.get(id).is_some_and(Vec::is_empty))
        });
        self.owner(graph)
            .fixed_errors(remaining, self.skipped.as_deref(), &self.overloads)
    }

    fn owner<'a>(&'a self, graph: &'a crate::modules::SourceGraph) -> &'a Session {
        self.owner.as_deref().unwrap_or(&graph.session)
    }

    pub(crate) fn original(
        &self,
        graph: &crate::modules::SourceGraph,
        native: Option<&crate::frontend::phase::Diagnostic>,
        extra: Option<FallbackChecks>,
    ) -> Result<(), String> {
        let owner = self.owner(graph);
        let roots = owner.closed_file_roots(
            &graph.modules,
            self.skipped.as_deref(),
            &self.overloads,
            Some(&graph.registered_source_errors.borrow()),
        );
        owner.closed_program_errors(&roots, native)?;
        if let Some(extra) = extra {
            owner.check_fallback_contracts(
                self.skipped.as_deref(),
                &self.overloads,
                extra.calls,
                roots
                    .iter()
                    .enumerate()
                    .filter(|(id, root)| {
                        !root.body_checked && !graph.modules[*id].registered_namespace
                    })
                    .map(|(id, _)| (id, id)),
                Some(OriginalFiles::new(
                    &owner.db,
                    owner.files.iter().copied().enumerate().collect::<Vec<_>>(),
                )),
                extra.checked_file.then_some(&graph.modules),
            )?;
        }
        Ok(())
    }
}

/// Source ownership used by the same diagnostics for checked graphs and object registrations.
pub(crate) trait ClosedSource {
    fn project_path(&self) -> Option<&Path>;
    /// The project source and module ID used by the original fixed checker.
    fn checked_source(&self, module: usize) -> Option<(usize, &Path)> {
        Some((module, self.project_path()?))
    }
    fn supplies_declarations(&self) -> bool {
        true
    }
}

impl ClosedSource for crate::modules::SourceModule {
    fn project_path(&self) -> Option<&Path> {
        self.checks_source_contracts().then_some(&self.path)
    }
    fn supplies_declarations(&self) -> bool {
        !self.bundled && !self.is_namespace()
    }
}

impl ClosedSource for (PathBuf, bool, Option<(usize, &Path)>) {
    fn project_path(&self) -> Option<&Path> {
        self.1.then_some(&self.0)
    }

    fn checked_source(&self, _: usize) -> Option<(usize, &Path)> {
        self.2
    }
}

/// Roles contributed by one checked file, independent of whether it emits diagnostics.
#[derive(Clone, Copy)]
struct ClosedFileRole {
    supplies_declarations: bool,
    /// Includes first-party stubs, which can own declared result scopes.
    first_party: bool,
    /// First-party executable source contributes call shapes and program writes.
    program: bool,
}

/// One file in the ordered closed-checker view. Only `original` refers to a
/// physical checked module; all checking and declaration ownership use `file`.
#[derive(Clone, Copy)]
pub(crate) struct ClosedFileRoot<'a> {
    file: File,
    role: ClosedFileRole,
    diagnostic_path: Option<&'a Path>,
    original: Option<(usize, &'a Path)>,
    skipped: &'a [TextRange],
    overloads: &'a [CheckedDiagnostic],
    body_checked: bool,
}

/// The selected source checker and its physical registration-to-file mapping.
pub(crate) struct RegisteredLayouts {
    session: Session,
    modules: HashMap<usize, usize>,
}

impl std::fmt::Debug for RegisteredLayouts {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("RegisteredLayouts")
            .field("modules", &self.modules)
            .finish_non_exhaustive()
    }
}

impl RegisteredLayouts {
    fn from_winners<'a>(
        session: impl FnOnce() -> Session,
        winners: impl Iterator<Item = (usize, crate::dynamic::RegisteredSource<'a>)>,
    ) -> Option<Self> {
        let modules: HashMap<_, _> = winners
            .filter(|(_, winner)| winner.declares_signatures)
            .filter_map(|(module, winner)| Some((winner.unit?, module)))
            .collect();
        (!modules.is_empty()).then(|| Self {
            session: session(),
            modules,
        })
    }

    /// Reuse the registered checker's syntax only for a file it parsed with this input.
    fn syntax_file(&self, path: &Path, input: &str) -> Option<(&Session, File)> {
        let session = &self.session;
        let file = session
            .db
            .files
            .try_system(&session.db, path.to_str()?.as_ref())?;
        (session.files.contains(&file) && session.file_matches_parser_input(file, input))
            .then_some((session, file))
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.modules.is_empty()
    }

    pub(crate) fn take(&mut self, unit: usize) -> Option<OperandTypes<'_>> {
        Some(self.session.operand_types(self.modules.remove(&unit)?))
    }
}

#[derive(Clone, Copy)]
pub(crate) struct OperandTypes<'a> {
    /// The selected registration owns application variable contracts.
    program_stores: bool,
    session: &'a Session,
    module: usize,
}

pub(crate) enum ArgumentContract {
    Checked,
    Dynamic,
}

#[derive(Clone, Copy)]
enum ScalarMatch {
    Assignable,
    Exact,
}

/// Ruff numbers nodes in source order for each indexed parse of a file.
#[derive(PartialEq)]
pub(crate) struct IndexedFileInput {
    path: ruff_db::files::FilePath,
    version: ruff_python_ast::PythonVersion,
    source: ruff_db::source::SourceText,
}

impl<'session> OperandTypes<'session> {
    /// Type parameter scopes need binding checks even when no private name can be mangled.
    pub(crate) fn needs_name_lowering(self, source: &str) -> bool {
        use ty_python_core::scope::ScopeKind;
        let db = &self.session.db;
        let index =
            ty_python_core::semantic_index(db, db.program_file(self.session.files[self.module]));
        // Non-ASCII identifiers can normalize to a name starting with two underscores.
        let may_mangle = std::cell::LazyCell::new(|| source.contains("__") || !source.is_ascii());
        index
            .scope_ids()
            .any(|id| match index.scope(id.file_scope_id(db)).kind() {
                ScopeKind::TypeParams => true,
                ScopeKind::Class => *may_mangle,
                _ => false,
            })
    }

    /// The input of the parse that [`Self::parsed`] returns for this module.
    pub(crate) fn indexed_input(self) -> IndexedFileInput {
        let db = &self.session.db;
        let file = db
            .program_file(self.session.files[self.module])
            .python_file(db);
        IndexedFileInput {
            path: file.file(db).path(db).clone(),
            version: file.python_version(db),
            source: ruff_db::source::source_text(db, file.file(db)),
        }
    }

    /// ty may defer a module's tokens and reparse its file on first use.
    pub(crate) fn tokens<'a>(self, parsed: &'a ParsedModuleRef) -> &'a Tokens {
        self.session.tokens(parsed)
    }

    pub(crate) fn matches_source(self, text: &str) -> bool {
        self.session.matches_parser_input(self.module, text)
    }

    pub(crate) fn parsed(self) -> ParsedModuleRef {
        self.session.parsed(self.session.files[self.module])
    }

    /// A forwarded operand can retain a source index while naming a different value.
    pub(crate) fn is_original_operand(self, operand: &Expr) -> bool {
        self.original_operand(&self.parsed(), operand.into())
            .is_some()
    }

    /// A physical call index can supply its callable and keyword layout at placement.
    pub(crate) fn original_call_index(self, call: &ExprCall) -> Option<ruff_python_ast::NodeIndex> {
        let parsed = self.parsed();
        self.original_operand(&parsed, call.into())?;
        Some(call.node_index.load())
    }

    pub(crate) fn scalar_type(self, operand: &Expr) -> Option<crate::ir::Type> {
        self.checked_scalar(operand.into(), ScalarMatch::Assignable)
    }

    /// Comprehension and deferred scopes can share their initializer's native
    /// checker. Only an actual module operand can witness an unconditional call.
    pub(crate) fn unconditional_module_call(self, call: &ExprCall) -> bool {
        self.original_operand(&self.parsed(), call.into())
            .is_some_and(|(_, scope, _)| {
                scope.is_global()
                    && self
                        .session
                        .unconditional_operand(self.module, scope, None, call.range())
            })
    }

    /// A read of the original formal on the regular function's unconditional path.
    pub(crate) fn unconditional_parameter(self, operand: &Expr) -> Option<TextRange> {
        let parsed = self.parsed();
        let (original, scope, file) = self.original_operand(&parsed, operand.into())?;
        let index = ty_python_core::semantic_index(&self.session.db, file);
        let function = index.scope(scope).node().as_function()?.node(&parsed);
        let parameter =
            self.session
                .parameter_read(self.session.files[self.module], &parsed, original)?;
        (function.parameters.range().contains_range(parameter)
            && self
                .session
                .unconditional_function_operand(self.module, function, operand.range()))
        .then_some(parameter)
    }

    /// A saved name or tuple member can still select one exact function.
    /// A shared callable layout alone does not identify a source declaration.
    pub(crate) fn function_declaration(
        self,
        operand: &Expr,
    ) -> Option<crate::modules::DefinitionId> {
        self.linked_declaration(operand, |ty| {
            matches!(ty, ty_python_semantic::types::Type::FunctionLiteral(_))
        })
    }

    /// The linked class that owns a nominal receiver at this physical operand.
    pub(crate) fn instance_declaration(
        self,
        operand: &Expr,
    ) -> Option<crate::modules::DefinitionId> {
        self.linked_declaration(operand, |ty| {
            matches!(ty, ty_python_semantic::types::Type::NominalInstance(_))
        })
    }

    fn linked_declaration(
        self,
        operand: &Expr,
        accepts: impl FnOnce(ty_python_semantic::types::Type<'session>) -> bool,
    ) -> Option<crate::modules::DefinitionId> {
        use ty_python_semantic::types::Type;

        let parsed = self.parsed();
        let (original, _, owner) = self.original_operand(&parsed, operand.into())?;
        let session = self.session;
        let model = SemanticModel::new(&session.db, owner);
        let ty = original.inferred_type(&model)?;
        if !accepts(ty) {
            return None;
        }
        let name = ty
            .definition(&session.db, &model.program_environment())?
            .focus_range(&session.db)?;
        let module = session.files.iter().position(|&file| file == name.file())?;
        let parsed = session.parsed(name.file());
        // Imre's statement indices address the folded module body.
        let body = session.module_suite(module, &parsed);
        let statement = body.partition_point(|stmt| stmt.end() <= name.range().start());
        let declared = match (ty, body.get(statement)?) {
            (Type::NominalInstance(_), Stmt::ClassDef(c)) => &c.name,
            (Type::FunctionLiteral(_), Stmt::FunctionDef(f)) => &f.name,
            _ => return None,
        };
        (declared.range() == name.range())
            .then_some(crate::modules::DefinitionId { module, statement })
    }

    /// Check a boxed source operand against the defining class of a fixed instance.
    pub(crate) fn matches_instance(
        self,
        operand: &Expr,
        value: &crate::ir::Expr,
        class: crate::modules::DefinitionId,
    ) -> bool {
        use ty_python_semantic::types::Type;
        if !matches!(value.source_position(), Some((range, _, None)) if range == operand.range()) {
            return false;
        }
        let session = self.session;
        let parsed = self.parsed();
        let Some((original, _, owner)) = self.original_operand(&parsed, operand.into()) else {
            return false;
        };
        let Some(ty @ Type::NominalInstance(_)) = session.inferred_operand_type(owner, original)
        else {
            return false;
        };
        session.is_class_declaration(&SemanticModel::new(&session.db, owner), ty, class)
    }

    /// Resolve a local annotation once, without evaluating its Python spelling.
    pub(crate) fn local_scalar_annotation(self, annotation: &Expr) -> Option<crate::ir::Type> {
        let parsed = self.parsed();
        let (original, _, file) = self.original_operand(&parsed, annotation.into())?;
        let db = &self.session.db;
        let model = SemanticModel::new(db, file);
        let declared = annotation_type(db, &model, original)?;
        Session::scalar_layout(
            db,
            &model.program_environment(),
            declared,
            ScalarMatch::Exact,
        )
    }

    pub(crate) fn with_program_stores(mut self, enabled: bool) -> Self {
        self.program_stores = enabled;
        self
    }

    /// Only the unique variable annotation reaching the indexed destination
    /// constrains a later store. Parameters have their own call boundary.
    pub(crate) fn declared_store(self, target: &Expr) -> Option<crate::ir::Type> {
        use ty_python_core::definition::DefinitionKind;
        if !self.program_stores {
            return None;
        }
        let db = &self.session.db;
        let file = self.session.files[self.module];
        let index = ty_python_core::semantic_index(db, db.program_file(file));
        let [binding] = index.try_definitions(db, ruff_python_ast::AnyNodeRef::from(target))? else {
            return None;
        };
        let parsed = self.parsed();
        let original = match binding.kind(db) {
            DefinitionKind::Assignment(a) => a.target(&parsed),
            DefinitionKind::For(a) => a.target(&parsed),
            _ => return None,
        };
        if original != target {
            return None;
        }
        let declaration = stores::reaching_declaration(db, *binding)?;
        let DefinitionKind::AnnotatedAssignment(ann) = declaration.kind(db) else {
            return None;
        };
        let annotation = ann.annotation(&parsed);
        if index.is_in_type_checking_block(declaration.file_scope(db), annotation.range()) {
            return None;
        }
        self.scalar_initializer(annotation, false)
    }

    /// Outside the program keep the existing function-local initializer policy.
    pub(crate) fn scalar_initializer(
        self,
        annotation: &Expr,
        local: bool,
    ) -> Option<crate::ir::Type> {
        use ty_python_semantic::types::KnownClass;
        if !self.program_stores && !local {
            return None;
        }
        let scalar = self.local_scalar_annotation(annotation)?;
        // ty can simplify an explicitly written numeric union to one scalar.
        // A single exact guard must not discard its other accepted arms.
        let alternatives: &[_] = match scalar {
            crate::ir::Type::Int if self.program_stores => &[KnownClass::Bool],
            crate::ir::Type::Float if self.program_stores => &[KnownClass::Int, KnownClass::Bool],
            _ => return Some(scalar),
        };
        let db = &self.session.db;
        let file = self.session.files[self.module];
        let model = SemanticModel::new(db, db.program_file(file));
        let wider = |model: &SemanticModel<'_>, annotation: &Expr| {
            alternatives.iter().any(|class| {
                let actual = class.to_instance(model.db(), &model.program_environment());
                Session::written_scalar_union_accepts(model, annotation, actual)
            })
        };
        let union = if let Expr::StringLiteral(text) = annotation
            && let Some((parsed, inner)) = model.enter_string_annotation(text)
        {
            wider(&inner, &parsed.syntax().body)
        } else {
            wider(&model, annotation)
        };
        (!union).then_some(scalar)
    }

    /// A dynamically typed item can keep its original handle in a Python container.
    pub(crate) fn dynamic_operand(self, operand: &Expr) -> bool {
        let parsed = self.parsed();
        let Some((original, _, file)) = self.original_operand(&parsed, operand.into()) else {
            return false;
        };
        self.session
            .inferred_operand_type(file, original)
            .is_some_and(Self::is_dynamic_operand)
    }

    fn is_dynamic_operand(value: ty_python_semantic::types::Type<'_>) -> bool {
        use ty_python_semantic::types::{DynamicType, Type};
        value.is_unknown() || matches!(value, Type::Dynamic(DynamicType::Any))
    }

    /// Check the source contract of an argument that stays boxed for a live call.
    pub(crate) fn argument_contract(
        self,
        operand: &Expr,
        callee: crate::modules::DefinitionId,
        index: usize,
        annotation: TextRange,
    ) -> Option<ArgumentContract> {
        let session = self.session;
        let parsed = self.parsed();
        let (original, _, owner) = self.original_operand(&parsed, operand.into())?;
        let file = owner
            .program(&session.db)
            .program_file(&session.db, session.files[callee.module]);
        let target = session.parsed_program_file(file);
        let parameter = session
            .module_suite(callee.module, &target)
            .get(callee.statement)
            .and_then(|stmt| stmt.as_function_def_stmt())
            .and_then(|def| def.parameters.iter_non_variadic_params().nth(index))
            .filter(|p| {
                p.annotation()
                    .is_some_and(|node| node.range() == annotation)
            })?;
        let model = SemanticModel::new(&session.db, file);
        let value = session.inferred_operand_type(owner, original)?;
        let expected = parameter.inferred_type(&model)?;
        if Self::accepts_type(&model, value, expected) {
            Some(ArgumentContract::Checked)
        } else if Self::is_dynamic_operand(value) {
            // A live Python call can consume the original value without a fixed result layout.
            Some(ArgumentContract::Dynamic)
        } else {
            None
        }
    }

    /// Can this physical return keep its Python handle under the declared result type?
    pub(crate) fn accepts_return_operand(self, operand: &Expr, declaration: TextRange) -> bool {
        use ty_python_core::scope::NodeWithScopeKind;
        use ty_python_semantic::types::Type;

        let parsed = self.parsed();
        let Some((operand, scope, file)) = self.original_operand(&parsed, operand.into()) else {
            return false;
        };
        let db = &self.session.db;
        let index = ty_python_core::semantic_index(db, file);
        let NodeWithScopeKind::Function(node) = index.scope(scope).node() else {
            return false;
        };
        let Some(annotation) = node
            .node(&parsed)
            .returns
            .as_deref()
            .filter(|e| e.range() == declaration)
        else {
            return false;
        };
        let model = SemanticModel::new(db, file);
        let Some(expected) = annotation_type(db, &model, annotation) else {
            return false;
        };
        self.session.inferred_operand_type(file, operand).is_some_and(|value| {
            let dynamic = |value| matches!(value, Type::Dynamic(_));
            !dynamic(value)
                && !matches!(value, Type::Union(union) if union.elements(db).iter().copied().any(dynamic))
                && Self::accepts_type(&model, value, expected)
        })
    }

    fn accepts_type<'db>(
        model: &SemanticModel<'db>,
        value: ty_python_semantic::types::Type<'db>,
        expected: ty_python_semantic::types::Type<'db>,
    ) -> bool {
        let db = model.db();
        let env = model.program_environment();
        let layout = |ty| Session::scalar_layout(db, &env, ty, ScalarMatch::Assignable);
        !value.is_unknown()
            && value.is_assignable_to(db, &env, expected)
            && layout(expected).is_none_or(|expected| layout(value) == Some(expected))
    }

    /// A dictionary lookup selects one function. Its complete binding must be
    /// possible for the written operands, even if another member rejects them.
    pub(crate) fn accepts_selected_call(self, call: &ExprCall) -> bool {
        use ty_python_core::scope::NodeWithScopeKind;
        use ty_python_semantic::types::Type;
        use ty_python_semantic::types::ide_support::{
            ResolvedDefinition, definitions_for_keyword_argument,
        };

        let parsed = self.parsed();
        let Some((Expr::Call(call), _, file)) = self.original_operand(&parsed, call.into()) else {
            return false;
        };
        let db = &self.session.db;
        let model = SemanticModel::new(db, file);
        let Some(Type::Union(union)) = call.func.inferred_type(&model) else {
            return false;
        };
        if !union
            .elements(db)
            .iter()
            .all(|ty| matches!(ty, Type::Callable(_) | Type::FunctionLiteral(_)))
        {
            return false;
        }
        let Some(keyword) = call.arguments.keywords.first() else {
            return false;
        };
        // A matching fixed declaration must bind this keyword. Its parameter
        // retains the defining scope even when the dictionary widens a function literal to Callable.
        definitions_for_keyword_argument(&model, keyword, call)
            .into_iter()
            .any(|binding| {
                let ResolvedDefinition::Definition(parameter) = binding else {
                    return false;
                };
                let owner = parameter.file(db);
                let NodeWithScopeKind::Function(function) = parameter.scope(db).node(db) else {
                    return false;
                };
                if !self.session.files.contains(&owner) {
                    return false;
                }
                let ast = self.session.parsed(owner);
                let function = function.node(&ast);
                if !function.decorator_list.is_empty() || function.type_params.is_some() {
                    return false;
                }
                let owner = SemanticModel::new(db, db.program_file(owner));
                crate::frontend::fixed_call_arguments(call, &function.parameters).is_some_and(
                    |bound| {
                        bound.into_iter().all(|(param, arg)| {
                            arg.inferred_type(&model)
                                .zip(param.inferred_type(&owner))
                                .is_some_and(|(value, expected)| {
                                    Self::accepts_type(&owner, value, expected)
                                })
                        })
                    },
                )
            })
    }

    /// The registered binder can place an unambiguous saved source call.
    /// The shared operand check validates its types at the original locations.
    pub(crate) fn binds_saved_spread(self, call: &ExprCall) -> bool {
        use ty_python_semantic::types::{Type, TypeDefinition};

        let parsed = self.parsed();
        let Some((Expr::Call(call), _, file)) = self.original_operand(&parsed, call.into()) else {
            return false;
        };
        let db = &self.session.db;
        let model = SemanticModel::new(db, file);
        let Some(ty @ (Type::FunctionLiteral(_) | Type::BoundMethod(_))) =
            call.func.inferred_type(&model)
        else {
            return false;
        };
        let Some(TypeDefinition::Function(def)) = ty.definition(db, &model.program_environment())
        else {
            return false;
        };
        let ty_python_core::definition::DefinitionKind::Function(f) = def.kind(db) else {
            return false;
        };
        let owner = def.file(db);
        if !self.session.files.contains(&owner) {
            return false;
        }
        let ast = self.session.parsed(owner);
        let function = f.node(&ast);
        if !function.decorator_list.is_empty() || function.type_params.is_some() {
            return false;
        }
        let bound = matches!(ty, Type::BoundMethod(_));
        // With a full positional prefix only empty ** displays could bind.
        // Ordinary keyword lowering already handles that case.
        if !call.arguments.args.iter().any(Expr::is_starred_expr)
            && call.arguments.args.len() + usize::from(bound) == function.parameters.len()
        {
            return false;
        }
        crate::frontend::fixed_display_call_arguments(call, &function.parameters, bound).is_some()
    }

    /// The untaken continuation needs the exact result of the original call.
    pub(crate) fn stopped_call_result(self, call: &ExprCall) -> Option<crate::ir::Type> {
        self.checked_scalar(call.into(), ScalarMatch::Exact)
    }

    fn checked_scalar(self, operand: ExprRef<'_>, rule: ScalarMatch) -> Option<crate::ir::Type> {
        let parsed = self.parsed();
        let (original, _, _) = self.original_operand(&parsed, operand)?;
        self.session
            .inferred_scalar_layout(self.module, original, rule)
    }

    /// Resolve a deferred physical name read to the binding in its module frame.
    pub(crate) fn reads_deferred_global(self, expression: &Expr) -> bool {
        let parsed = self.parsed();
        let Some((Expr::Name(name), scope, _)) = self.original_operand(&parsed, expression.into())
        else {
            return false;
        };
        let session = self.session;
        let file = session.files[self.module];
        *deferred_global(&session.db, file, scope, name.id.clone())
    }

    /// A nested function can publish a name that has no assignment in the module body.
    pub(crate) fn reads_nested_module_binding(self, expression: &Expr) -> bool {
        let parsed = self.parsed();
        let Some((original, scope, file)) = self.original_operand(&parsed, expression.into())
        else {
            return false;
        };
        if !scope.is_global() {
            return false;
        }
        let db = &self.session.db;
        let index = ty_python_core::semantic_index(db, file);
        let Some(usage) = index.try_expression_use_id(original.into()) else {
            return false;
        };
        index.use_def_map(db, scope).bindings_at_use(usage).any(|binding| {
            binding.binding.definition().is_some_and(|definition| {
                matches!(definition.kind(db), ty_python_core::definition::DefinitionKind::NestedBindings(bindings)
                    if bindings.visible_binding_sources(db, index, scope).next().is_some())
            })
        })
    }

    pub(crate) fn is_bound_method(self, method: &Expr) -> bool {
        let parsed = self.parsed();
        let Some((original, _, file)) = self.original_operand(&parsed, method.into()) else {
            return false;
        };
        let session = self.session;
        let model = SemanticModel::new(&session.db, file);
        use ty_python_semantic::types::Type;
        let bound = |ty| matches!(ty, Type::BoundMethod(_));
        match original.inferred_type(&model) {
            Some(Type::Union(union)) => union.elements(&session.db).iter().copied().all(bound),
            Some(ty) => bound(ty),
            None => false,
        }
    }

    fn original_operand<'p>(
        self,
        parsed: &'p ParsedModuleRef,
        operand: ExprRef<'_>,
    ) -> Option<(&'p Expr, FileScopeId, ProgramFile<'session>)> {
        use ruff_python_ast::{AnyRootNodeRef, ExprContext, HasNodeIndex};
        let session = self.session;
        let file = session.db.program_file(session.files[self.module]);
        let index = ty_python_core::semantic_index(&session.db, file);
        // Forwarding may preserve a node index while changing the expression it evaluates.
        let scope = index.try_expression_scope_id(&operand)?;
        let AnyRootNodeRef::Expr(original) = parsed.get_by_index(operand.node_index().load())
        else {
            return None;
        };
        if !ruff_python_ast::AnyNodeRef::from(original).ptr_eq(operand.into())
            && ExprRef::from(original) != operand
            || original
                .as_name_expr()
                .is_some_and(|name| name.ctx != ExprContext::Load)
        {
            return None;
        }
        Some((original, scope, file))
    }
}

/// Check the winning runtime registrations together so that imports see the same definitions.
pub(crate) fn check_registered_project<'a>(
    root: &Path,
    extension_roots: &[PathBuf],
    sources: impl IntoIterator<
        Item = crate::dynamic::RegisteredSource<'a>,
        IntoIter: ExactSizeIterator + Clone,
    >,
    has_file_body: Option<&dyn Fn(&str) -> bool>,
    checked: Option<(
        &crate::modules::SourceGraph,
        &crate::dynamic::ProviderSources<'_>,
        Option<FallbackChecks>,
    )>,
    refusal: Option<&crate::frontend::phase::Diagnostic>,
    cache: Option<(&mut AnalysisCache, bool)>,
) -> Result<Option<RegisteredLayouts>, String> {
    let sources = sources.into_iter();
    let extra = checked.and_then(|(_, _, extra)| extra);
    let (checked, providers) = checked.map(|(g, p, _)| (g, p)).unzip();
    let requested_class = checked
        .zip(refusal)
        .and_then(|(graph, report)| match report.kind {
            crate::frontend::phase::Kind::SourceClassReturn { owner, class } => {
                Some((graph, report, owner, class))
            }
            _ => None,
        });
    let capacity = sources.len();
    let saved_graph =
        checked.is_some_and(|graph| graph.modules[graph.entry].saved_source_contract());
    let selected = sources.filter(|source| !source.uses_typeshed_interface());
    let sources = selected
        .clone()
        .filter(|source| !(saved_graph && source.is_original_bundled_provider()));
    if sources.clone().next().is_none() {
        return requested_class.map_or(Ok(None), |(_, report, ..)| Err(report.to_string()));
    }
    let declarations = providers
        .into_iter()
        .flat_map(|p| p.values().copied())
        .filter(|(path, _)| path.extension().is_some_and(|ext| ext == "pyi"));
    let mut admitted_saved = false;
    if requested_class.is_none()
        && let Some(graph) = checked
        && !graph.has_checked_only_import
        && declarations.clone().next().is_none()
        && let Some(contract) = &graph.source_contract
    {
        let session = &graph.session;
        let entry_name = &graph.modules[graph.entry].name;
        // runpy can select a physical entry whose spelling cannot appear in an import.
        let file_entry = graph.registered_startup
            // Type-only imports in this session are not all installed for the selected sources.
            && session.declarations.is_empty()
            && ty_module_resolver::ModuleName::new(entry_name).is_none()
            && sources.clone().any(|s| {
                s.main_body
                    && s.is_program
                    && s.checked_module == Some(graph.entry)
                    && s.name == entry_name
            });
        let mut matched = std::collections::HashSet::new();
        let admitted = sources.clone().all(|winner| {
            let Some(id) = winner.checked_module else {
                return false;
            };
            if winner.is_program != graph.modules[id].checks_source_contracts()
                || !matched.insert(id)
            {
                return false;
            }
            let module = &graph.modules[id];
            let file = session.files[id];
            // A slot can survive while its semantic path, source or parser input changes.
            if !crate::modules::same_source_path(
                winner.semantic_path.unwrap_or(winner.path),
                &module.path,
            ) || winner.source != module.original_source()
                || !(session.file_matches_parser_input(file, &module.source)
                    || session.file_matches_parser_input(
                        file,
                        &imre_ast::indentation::prepare(&module.source).text,
                    ))
            {
                return false;
            }
            if (file_entry && id == graph.entry) || winner.name == "__main__" {
                return true;
            }
            // A checked bundled declaration can mask a different runtime definition.
            let model = SemanticModel::new(&session.db, session.db.program_file(file));
            model
                .resolve_module(Some(winner.name), 0)
                .and_then(|m| m.file(&session.db))
                == Some(file)
        });
        let admitted = admitted
            && graph.modules.iter().enumerate().all(|(id, module)| {
                module.bundled
                    || module.is_namespace()
                    || module.path.extension().is_some_and(|ext| ext == "pyi")
                    || matched.contains(&id)
            });
        admitted_saved = saved_graph && admitted;
        // An exact saved application can still import a different SDK adapter.
        // Admission covers the files, but the selected bindings need their own check.
        if admitted && providers.is_none_or(HashMap::is_empty) {
            let winners = sources.map(|winner| (winner.checked_module.unwrap(), winner));
            let owner = contract.owner(graph);
            graph.session.check_registered_execution(
                || contract.original(graph, refusal, extra),
                winners.clone(),
                has_file_body,
                checked.zip(refusal),
                Some((graph, owner)),
            )?;
            return Ok(RegisteredLayouts::from_winners(
                || graph.session.clone(),
                winners.filter(|(id, winner)| {
                    crate::modules::same_source_path(&graph.modules[*id].path, winner.path)
                }),
            ));
        }
    }

    if let Some(graph) = checked.filter(|_| saved_graph && !admitted_saved) {
        return Err(format!(
            "cannot save module {:?}: selected registrations do not match its original checked source graph",
            graph.modules[graph.entry].name
        ));
    }

    let sources = selected;
    let mut session = Session::with_storage(
        root,
        extension_roots,
        salsa::Storage::default(),
        Some(&|path| {
            sources
                .clone()
                .any(|winner| winner.matches_bundled_source(path))
        }),
    )?;
    let mut paths = Vec::with_capacity(capacity);
    for (path, source) in declarations {
        session.register_file(path, source, crate::SourceKind::File)?;
        paths.push((path.to_owned(), false, None));
    }
    // Static SDK declarations can type an import even though there is no Python
    // body to register. An actual same-name registration supplies its own types.
    if let Some(graph) = checked {
        for winner in sources.clone().filter(|s| s.declares_signatures) {
            if let Some(stub) = winner.guarded_stub {
                let path = winner
                    .semantic_path
                    .unwrap_or(winner.path)
                    .with_extension("pyi");
                if !paths.iter().any(|(registered, _, _)| *registered == path) {
                    let source = ruff_db::source::source_text(&graph.session.db, stub);
                    let spelling = path.to_str().ok_or("module paths must be valid UTF-8")?;
                    let file = session.write_file(spelling, source.as_str())?;
                    session.files.push(file);
                    paths.push((path, false, None));
                }
            }
        }
        let replaced: std::collections::HashSet<_> =
            sources.clone().map(|winner| winner.name).collect();
        for module in &graph.modules {
            if !module.bundled
                && module.path.extension().is_some_and(|ext| ext == "pyi")
                && !replaced.contains(module.name.as_str())
            {
                session.register_file(&module.path, &module.source, crate::SourceKind::File)?;
                paths.push((module.path.clone(), false, None));
            }
        }
    }
    let first_winner = paths.len();
    let mut profile_exclusions = Vec::new();
    for winner in sources.clone() {
        let crate::dynamic::RegisteredSource {
            path,
            source,
            is_program,
            kind,
            ..
        } = winner;
        let path = match (winner.semantic_path, kind) {
            (Some(path), _) => path.to_owned(),
            (None, crate::SourceKind::Command) => root.join("<string>.py"),
            _ => path.to_owned(),
        };
        let source = crate::normalize_source(source, kind)
            .map_err(|error| format!("{}: {error}", path.display()))?;
        let checked_source = winner.checked_module.and_then(|id| {
            let module = &checked?.modules[id];
            (module.checks_source_contracts() && module.original_source() == winner.source)
                .then_some((id, module.path.as_path()))
        });
        if let Some((graph, (id, _))) = checked.zip(checked_source)
            && (kind == crate::SourceKind::Command) == (graph.virtual_command && id == graph.entry)
        {
            // The loader checked these original bytes under the same form-feed rules.
            // The selected declarations need their own file even if inference rewrote the graph.
            let input = imre_ast::indentation::prepare(&source);
            let file = session.write_file(
                path.to_str().ok_or("module paths must be valid UTF-8")?,
                &input.text,
            )?;
            session.files.push(file);
        } else {
            session.register_file(&path, &source, kind)?;
        }
        if let Some((graph, (id, _))) = checked.zip(checked_source) {
            let ranges = graph.entry_profile.ranges(id).collect::<Vec<_>>();
            if !ranges.is_empty() {
                profile_exclusions.push((session.files.len() - 1, ranges));
            }
        }
        let original = checked_source.filter(|_| winner.declares_signatures && is_program);
        paths.push((path, is_program, original));
    }
    session.set_profile_exclusions(profile_exclusions);
    if let Some((cache, true)) = cache {
        cache.restore_selected_diagnostics(&mut session)?;
    } else {
        session.set_closed_program_rules();
    }
    session.explicit_check = checked.is_some_and(|g| g.session.explicit_check);
    let winners = (first_winner..).zip(sources);
    session.check_registered_execution(
        || {
            let mut roots = session.closed_file_roots(&paths, None, &[], None);
            // Provider edits can invalidate narrowing in an unchanged caller.
            let mut same_bindings = false;
            if let Some(graph) = checked
                && let Some(contract) = &graph.source_contract
            {
                let mut unchanged = vec![false; graph.modules.len()];
                for (selected, winner) in winners.clone() {
                    if let Some((id, original)) = paths[selected].2 {
                        unchanged[id] = crate::modules::same_source_path(
                            original,
                            winner.semantic_path.unwrap_or(winner.path),
                        );
                    }
                }
                same_bindings = graph
                    .modules
                    .iter()
                    .enumerate()
                    .all(|(id, module)| !module.checks_source_contracts() || unchanged[id]);
                for root in &mut roots {
                    if let Some((id, _)) = root.original {
                        if let Some(skipped) = &contract.skipped {
                            root.skipped = &skipped[id];
                        }
                        if same_bindings {
                            root.overloads = &contract.overloads[id];
                        }
                    }
                }
            }
            session.closed_program_errors(&roots, refusal)?;
            if let Some((graph, extra)) = checked.zip(extra)
                && let Some(contract) = &graph.source_contract
            {
                // Keep the loader's extra call checks only for surviving source slots.
                // Their imports and declarations belong to this selection.
                let surviving = winners.clone().filter_map(|(selected, winner)| {
                    let id = winner.checked_module?;
                    let module = &graph.modules[id];
                    (!module.registered_namespace
                        && module.original_source() == winner.source
                        && !providers.is_some_and(|p| p.contains_key(&id)))
                    .then_some((selected, id))
                });
                session.check_fallback_contracts(
                    contract.skipped.as_deref(),
                    &contract.overloads,
                    extra.calls,
                    surviving,
                    same_bindings.then(|| {
                        OriginalFiles::new(
                            &session.db,
                            roots
                                .iter()
                                .filter_map(|root| Some((root.original?.0, root.file)))
                                .collect::<Vec<_>>(),
                        )
                    }),
                    extra.checked_file.then_some(&graph.modules),
                )?;
            }
            if let Some((graph, report, owner, class)) = requested_class {
                session
                    .check_selected_class_return(graph, owner, class, winners.clone())
                    .ok_or_else(|| report.to_string())??;
            }
            Ok(())
        },
        winners.clone(),
        has_file_body,
        checked.zip(refusal),
        None,
    )?;
    Ok(RegisteredLayouts::from_winners(|| session, winners))
}

#[salsa::tracked]
fn deferred_global(
    db: &dyn Db,
    file: File,
    scope: FileScopeId,
    name: ruff_python_ast::name::Name,
) -> bool {
    let index = ty_python_core::semantic_index(db, db.program_file(file));
    let Some(symbol) = index.place_table(scope).symbol_id(name.as_str()) else {
        return false;
    };
    index.symbol_resolves_to_global_scope(symbol, scope)
        && index
            .place_table(FileScopeId::global())
            .symbol_by_name(name.as_str())
            .is_some_and(|symbol| symbol.is_bound())
        && index
            .ancestor_scopes(scope)
            .any(|(_, scope)| !scope.is_eager())
}

impl Session {
    /// The ty file of a compiled module, for `class_facts`.
    pub(crate) fn class_file(&self, module: usize) -> Option<File> {
        self.files.get(module).copied()
    }

    /// ty's view of any file of this program, for `class_facts`.
    pub(crate) fn class_model(&self, file: File) -> SemanticModel<'_> {
        SemanticModel::new(&self.db, self.db.program_file(file))
    }

    /// A parser option can use the module's binding when its own source scope leaves the name free.
    pub(crate) fn reads_module_binding(&self, module: usize, expression: &Expr) -> bool {
        let Some(name) = expression.as_name_expr() else {
            return false;
        };
        let file = self.db.program_file(self.files[module]);
        let index = ty_python_core::semantic_index(&self.db, file);
        index
            .try_expression_scope_id(expression)
            .and_then(|scope| index.place_table(scope).symbol_by_name(name.id.as_str()))
            .is_some_and(|symbol| {
                !symbol.is_bound() && !symbol.is_declared() && !symbol.is_nonlocal()
            })
    }

    /// Resolve a store in its binding scope. A function's `global` statement
    /// refers to the module's declaration, even when this write has none.
    pub(crate) fn inferred_name_store(&self, module: usize, target: &Expr) -> bool {
        let Some(name) = target.as_name_expr() else {
            return false;
        };
        let index =
            ty_python_core::semantic_index(&self.db, self.db.program_file(self.files[module]));
        let Some(scope) = index.try_expression_scope_id(target) else {
            return false;
        };
        let Some(symbol) = index.place_table(scope).symbol_by_name(name.id.as_str()) else {
            return false;
        };
        if scope.is_global() || symbol.is_global() {
            index
                .place_table(FileScopeId::global())
                .symbol_by_name(name.id.as_str())
                .is_some_and(|global| global.is_bound() && !global.is_declared())
        } else {
            self.inferred_local_definitions(module, target).is_some()
        }
    }

    /// Find the definitions of an unannotated function local with multiple writes.
    pub(crate) fn inferred_local_definitions(
        &self,
        module: usize,
        target: &Expr,
    ) -> Option<impl Iterator<Item = ty_python_core::definition::Definition<'_>>> {
        let name = target.as_name_expr()?;
        let file = self.files[module];
        let index = ty_python_core::semantic_index(&self.db, self.db.program_file(file));
        let scope = index.try_expression_scope_id(target)?;
        let table = index.place_table(scope);
        let id = table.symbol_id(name.id.as_str())?;
        let symbol = table.symbol(id);
        if index.scope(scope).kind() != ty_python_core::scope::ScopeKind::Function
            || !symbol.is_local()
            || !symbol.is_reassigned()
            || symbol.is_declared()
        {
            return None;
        }
        Some(
            index
                .use_def_map(&self.db, scope)
                .definitions_with_usage()
                .filter_map(move |(_, definition, _)| {
                    (definition.place(&self.db).as_symbol() == Some(id)).then_some(definition)
                }),
        )
    }

    /// Pick a layout for an inferred local whose initial value is None and whose other
    /// writes all produce the same scalar.
    pub(crate) fn inferred_optional_payload(
        &self,
        module: usize,
        target: &Expr,
    ) -> Option<crate::ir::Type> {
        use ty_python_core::definition::DefinitionKind;
        use ty_python_semantic::types::{ProgramEnvironment, Type as Ty};

        let definitions = self.inferred_local_definitions(module, target)?;
        let file = self.files[module];
        let parsed = self.parsed(file);
        let env = ProgramEnvironment::from_file(self.db.program_file(file));
        let exact = |ty| Self::scalar_layout(&self.db, &env, ty, ScalarMatch::Exact);
        let mut payload = None;
        for definition in definitions {
            let store = match definition.kind(&self.db) {
                // The index records a loop's incoming value alongside the statements that write it.
                DefinitionKind::LoopHeader(_) => continue,
                DefinitionKind::Assignment(store) => store,
                _ => return None,
            };
            if store.unpack().is_some() {
                return None;
            }
            let rhs = store.value(&parsed);
            if rhs.is_none_literal_expr() {
                continue;
            }
            let inferred = self.inferred_layout_type(module, rhs)?;
            let ty = match inferred {
                Ty::Intersection(bounds) => bounds.iter_positive(&self.db).find_map(exact),
                Ty::LiteralValue(literal) if !literal.is_enum() => {
                    Self::scalar_layout(&self.db, &env, inferred, ScalarMatch::Assignable)
                }
                ty => exact(ty),
            }?;
            if ty == crate::ir::Type::None {
                continue;
            }
            if payload.replace(ty).is_some_and(|prior| prior != ty) {
                return None;
            }
        }
        payload
    }

    /// The class namespace supplies a name before Python falls back to its module.
    pub(crate) fn reads_outer_name(&self, module: usize, expression: &Expr) -> bool {
        let file = self.db.program_file(self.files[module]);
        let index = ty_python_core::semantic_index(&self.db, file);
        index
            .try_expression_scope_id(expression)
            .zip(index.try_expression_use_id(expression.into()))
            .is_some_and(|(scope, use_id)| {
                !index
                    .use_def_map(&self.db, scope)
                    .bindings_at_use(use_id)
                    .any(|binding| binding.binding.definition().is_some())
            })
    }

    /// A plain store can still initialize a name declared by an earlier annotation.
    pub(crate) fn unannotated_module_store(&self, module: usize, target: &Expr) -> bool {
        let file = self.db.program_file(self.files[module]);
        let index = ty_python_core::semantic_index(&self.db, file);
        let Some([definition]) = index.try_definitions(&self.db, ruff_python_ast::AnyNodeRef::from(target)) else {
            return false;
        };
        !index
            .use_def_map(&self.db, FileScopeId::global())
            .declarations_at_binding(*definition)
            .any(|item| item.declaration.definition().is_some())
    }

    /// A single definition in the enclosing scope can be captured by value
    /// when no nested function can write the binding through a nonlocal cell.
    pub(crate) fn stable_enclosing_binding(
        &self,
        module: usize,
        function: &ruff_python_ast::StmtFunctionDef,
        name: &str,
    ) -> bool {
        use ty_python_core::scope::NodeWithScopeRef;

        let index =
            ty_python_core::semantic_index(&self.db, self.db.program_file(self.files[module]));
        let Some(inner) = index.try_node_scope(NodeWithScopeRef::Function(function)) else {
            return false;
        };
        let Some((outer, _)) = index.ancestor_scopes(inner).nth(1) else {
            return false;
        };
        let places = index.place_table(outer);
        let Some(symbol) = places.symbol_id(name) else {
            return false;
        };
        places.symbol(symbol).is_local()
            && index
                .use_def_map(&self.db, outer)
                .definitions_with_usage()
                .filter(|(_, def, _)| def.place(&self.db).as_symbol() == Some(symbol))
                .count()
                == 1
            && !index.scope_ids().any(|scope| {
                let scope = scope.file_scope_id(&self.db);
                index
                    .place_table(scope)
                    .symbol_by_name(name)
                    .is_some_and(|s| s.is_nonlocal() && s.is_bound())
                    && index.ancestor_scopes(scope).any(|(id, _)| id == outer)
            })
    }

    /// A deferred read of this global can refer to the earlier physical definition.
    pub(crate) fn function_reads_global(
        &self,
        module: usize,
        function: &ruff_python_ast::StmtFunctionDef,
        name: &ruff_python_ast::name::Name,
    ) -> bool {
        let file = self.files[module];
        let index = ty_python_core::semantic_index(&self.db, self.db.program_file(file));
        index
            .try_node_scope(ty_python_core::scope::NodeWithScopeRef::Function(function))
            .is_some_and(|scope| *deferred_global(&self.db, file, scope, name.clone()))
    }

    /// Visit the ordinary source functions that read one of these module bindings.
    pub(crate) fn module_function_readers(
        &self,
        module: usize,
        names: &std::collections::HashSet<&str>,
        mut accepts: impl FnMut(&ruff_python_ast::StmtFunctionDef) -> bool,
    ) -> Option<()> {
        let file = self.files[module];
        let index = ty_python_core::semantic_index(&self.db, self.db.program_file(file));
        let parsed = self.parsed(file);
        for scope in index.scope_ids() {
            let scope = scope.file_scope_id(&self.db);
            if scope.is_global() {
                continue;
            }
            let places = index.place_table(scope);
            let mut used = false;
            for name in names {
                if let Some(symbol) = places.symbol_id(name)
                    && places.symbol(symbol).is_used()
                {
                    if !index.symbol_resolves_to_global_scope(symbol, scope) {
                        return None;
                    }
                    used = true;
                }
            }
            if used {
                let function = index.scope(scope).node().as_function()?;
                if !index.parent_scope_id(scope)?.is_global() || !accepts(function.node(&parsed)) {
                    return None;
                }
            }
        }
        Some(())
    }

    /// This scope has only local values and the supplied fixed globals, with no member or import bindings.
    pub(crate) fn function_uses_fixed_names(
        &self,
        module: usize,
        function: &ruff_python_ast::StmtFunctionDef,
        eager_displays: bool,
        fixed_global: impl Fn(&str) -> bool,
    ) -> bool {
        let displays = if eager_displays {
            EagerDisplays::Allowed
        } else {
            EagerDisplays::Excluded
        };
        self.function_reads_only(
            module,
            function,
            displays,
            |_| true,
            fixed_global,
            |_| false,
        )
    }

    /// Check indexed bindings used by a fixed body. An unclassified member is
    /// passed as `None`, so callers can leave member semantics to checked operations.
    pub(crate) fn function_reads_only(
        &self,
        module: usize,
        function: &ruff_python_ast::StmtFunctionDef,
        displays: EagerDisplays,
        allowed_local_read: impl Fn(&str) -> bool,
        fixed_global: impl Fn(&str) -> bool,
        fixed_member: impl Fn(Option<&str>) -> bool,
    ) -> bool {
        use ty_python_core::scope::{NodeWithScopeKind, NodeWithScopeRef};

        let file = self.db.program_file(self.files[module]);
        let index = ty_python_core::semantic_index(&self.db, file);
        let Some(scope) = index.try_node_scope(NodeWithScopeRef::Function(function)) else {
            return false;
        };
        let fixed = |scope| {
            let places = index.place_table(scope);
            places
                .members()
                .all(|member| fixed_member(member.as_instance_attribute()))
                && places.symbols().all(|symbol| {
                    if symbol.is_local() {
                        !symbol.is_used() || allowed_local_read(symbol.name().as_str())
                    } else {
                        fixed_global(symbol.name().as_str())
                    }
                })
                && !index
                    .use_def_map(&self.db, scope)
                    .definitions_with_usage()
                    .any(|(_, definition, _)| definition.kind(&self.db).is_import())
        };
        let mut children = index.child_scopes(scope).peekable();
        !function.is_async
            && !scope.is_generator_function(index)
            && (displays != EagerDisplays::Required || children.peek().is_some())
            && fixed(scope)
            && children.all(|(id, child)| {
                displays != EagerDisplays::Excluded
                    && matches!(
                        child.node(),
                        NodeWithScopeKind::ListComprehension(_)
                            | NodeWithScopeKind::SetComprehension(_)
                            | NodeWithScopeKind::DictComprehension(_)
                    )
                    && index.child_scopes(id).next().is_none()
                    && fixed(id)
            })
    }

    /// Query the already indexed declarations in this physical scope.
    pub(crate) fn has_annotated_empty_list(
        &self,
        module: usize,
        function: Option<&ruff_python_ast::StmtFunctionDef>,
        matches_annotation: impl Fn(&Expr) -> bool,
    ) -> bool {
        use ty_python_core::definition::DefinitionKind;
        use ty_python_core::scope::NodeWithScopeRef;
        let file = self.db.program_file(self.files[module]);
        let index = ty_python_core::semantic_index(&self.db, file);
        let scope = match function {
            Some(function) => {
                let Some(scope) = index.try_node_scope(NodeWithScopeRef::Function(function)) else {
                    return false;
                };
                scope
            }
            None => FileScopeId::global(),
        };
        let places = index.place_table(scope);
        let parsed = self.parsed(self.files[module]);
        let definitions = index.use_def_map(&self.db, scope);
        places
            .symbols()
            .filter(|symbol| symbol.is_declared())
            .any(|symbol| {
                let id = places.symbol_id(symbol.name()).expect("indexed symbol");
                definitions
                    .reachable_symbol_declarations(id)
                    .filter_map(|item| item.declaration.definition())
                    .any(|def| {
                        matches!(def.kind(&self.db), DefinitionKind::AnnotatedAssignment(a)
                    if matches!(a.value(&parsed), Some(Expr::List(list)) if list.elts.is_empty())
                        && matches_annotation(a.annotation(&parsed)))
                    })
            })
    }

    /// Whether the indexed module scope binds a name at or after this statement.
    pub(crate) fn binds_module_name_from(&self, module: usize, start: TextSize) -> bool {
        let file = self.files[module];
        let index = ty_python_core::semantic_index(&self.db, self.db.program_file(file));
        let parsed = self.parsed(file);
        index
            .use_def_map(&self.db, FileScopeId::global())
            .definitions_with_usage()
            .any(|(_, definition, _)| {
                definition.place(&self.db).as_symbol().is_some()
                    && definition.focus_range(&self.db, &parsed).start() >= start
            })
    }

    pub(crate) fn unreachable_range(
        &self,
        module: usize,
        range: TextRange,
    ) -> Option<ty_python_semantic::types::ide_support::UnreachableKind> {
        let file = self.db.program_file(self.files[module]);
        ty_python_semantic::types::ide_support::unreachable_ranges(&self.db, file)
            .iter()
            .find(|dead| dead.range.contains_range(range))
            .map(|dead| dead.kind)
    }

    /// A module operand follows the statement's normal continuation if they have
    /// the same use-def condition. Calls before the statement may themselves raise.
    pub(crate) fn unconditional_module_operand(
        &self,
        module: usize,
        statement: ruff_text_size::TextSize,
        operand: TextRange,
    ) -> bool {
        self.unconditional_operand(
            module,
            ty_python_core::FileScopeId::global(),
            Some(statement),
            operand,
        )
    }

    /// Whether the callable body selected by the frontend can complete without a return.
    pub(crate) fn call_may_return_implicitly(
        &self,
        module: usize,
        function: &ruff_python_ast::StmtFunctionDef,
    ) -> bool {
        use ty_python_core::reachability_constraints::ScopedReachabilityConstraintId;

        let file = self.db.program_file(self.files[module]);
        let index = ty_python_core::semantic_index(&self.db, file);
        let Some(scope) =
            index.try_node_scope(ty_python_core::scope::NodeWithScopeRef::Function(function))
        else {
            return true;
        };
        function.is_async
            || scope.is_generator_function(index)
            || index.use_def_map(&self.db, scope).end_of_scope_reachability()
                != ScopedReachabilityConstraintId::ALWAYS_FALSE
    }

    /// Whether an outer raise rules out a normal exit from this source function.
    pub(crate) fn nonreturning_function(
        &self,
        module: usize,
        function: &ruff_python_ast::StmtFunctionDef,
    ) -> bool {
        function.decorator_list.is_empty()
            && function
                .body
                .iter()
                .any(ruff_python_ast::Stmt::is_raise_stmt)
            && !self.call_may_return_implicitly(module, function)
            && explicit_returns(function).is_empty()
    }

    pub(crate) fn has_reachable_return(
        &self,
        module: usize,
        returns: &[&ruff_python_ast::StmtReturn],
    ) -> bool {
        let file = self.db.program_file(self.files[module]);
        let excluded = ty_python_semantic::types::ide_support::unreachable_ranges(&self.db, file);
        returns
            .iter()
            .any(|ret| !excluded.iter().any(|r| r.range.contains_range(ret.range())))
    }

    pub(crate) fn unconditional_function_operand(
        &self,
        module: usize,
        function: &ruff_python_ast::StmtFunctionDef,
        operand: TextRange,
    ) -> bool {
        let file = self.db.program_file(self.files[module]);
        let index = ty_python_core::semantic_index(&self.db, file);
        let Some(scope) =
            index.try_node_scope(ty_python_core::scope::NodeWithScopeRef::Function(function))
        else {
            return false;
        };
        !scope.is_generator_function(index)
            && self.unconditional_operand(module, scope, None, operand)
    }

    fn unconditional_operand(
        &self,
        module: usize,
        scope: ty_python_core::FileScopeId,
        statement: Option<ruff_text_size::TextSize>,
        operand: TextRange,
    ) -> bool {
        let file = self.db.program_file(self.files[module]);
        let index = ty_python_core::semantic_index(&self.db, file);
        let flow = index.use_def_map(&self.db, scope);
        let condition = |range: TextRange| {
            flow.range_reachability()
                .filter(|(scope, _)| scope.contains_range(range))
                .min_by_key(|(scope, _)| scope.len())
                // The use-def map omits its default, always-reachable intervals.
                .map_or(ty_python_core::reachability_constraints::ScopedReachabilityConstraintId::ALWAYS_TRUE, |(_, condition)| condition)
        };
        let required = statement.map_or(
            ty_python_core::reachability_constraints::ScopedReachabilityConstraintId::ALWAYS_TRUE,
            |start| condition(TextRange::at(start, 1.into())),
        );
        condition(operand) == required && self.unreachable_range(module, operand).is_none()
    }

    /// Check both execution boundaries against the winners of the same registered program.
    fn check_registered_execution<'a>(
        &self,
        contracts: impl FnOnce() -> Result<(), String>,
        sources: impl Iterator<Item = (usize, crate::dynamic::RegisteredSource<'a>)> + Clone,
        has_file_body: Option<&dyn Fn(&str) -> bool>,
        native: Option<(
            &crate::modules::SourceGraph,
            &crate::frontend::phase::Diagnostic,
        )>,
        original: Option<(&crate::modules::SourceGraph, &Session)>,
    ) -> Result<(), String> {
        let mut captures = execution::CapturedImports::default();
        let checked;
        let report = if let Some((entry, start)) = sources.clone().find(|(_, source)| {
            source.declares_signatures
                && match source.initial {
                    None => false,
                    Some(crate::dynamic::EntryStart::Immediate) => true,
                    Some(crate::dynamic::EntryStart::After(path)) => sources
                        .clone()
                        .find(|(_, candidate)| candidate.path == path)
                        .is_some_and(|(id, _)| self.empty_initializer(id)),
                }
        }) {
            // runpy imports the parent package before executing the selected body
            // as __main__. Only an inert parent can be passed without running code.
            let (entry, start) = if !start.main_body && self.empty_initializer(entry) {
                sources
                    .clone()
                    .find(|(_, s)| s.main_body && s.declares_signatures)
                    .unwrap_or((entry, start))
            } else {
                (entry, start)
            };
            let closed = original.and_then(|(graph, _)| {
                let closed = graph.closed_initializer.as_ref()?;
                let module = &graph.modules[graph.entry];
                (entry == graph.entry
                    && start.checked_module == Some(entry)
                    && crate::modules::same_source_path(start.path, &module.path)
                    && start.source == module.source
                    && start.source == module.original_source())
                .then_some(closed)
            });
            let initializer = if let Some(closed) = closed {
                // No import was queried on this prefix, so no imported function was captured.
                closed
            } else {
                let selected: HashMap<_, _> = sources
                    .clone()
                    .map(|(id, source)| {
                        (
                            source.name,
                            initializer_calls::InitializerSource {
                                module: id,
                                path: source.path,
                                declares_signatures: source.declares_signatures,
                                native: native.and_then(|(graph, report)| {
                                    let id = source.checked_module?;
                                    let module = &graph.modules[id];
                                    (crate::modules::same_source_path(source.path, &module.path)
                                        && source.source == module.original_source())
                                    .then_some((id, report))
                                }),
                            },
                        )
                    })
                    .collect();
                let owner = original.map_or(self, |(_, owner)| owner);
                checked = owner.checked_initializer_calls(
                    (entry, start.path),
                    start.main_body,
                    |name| selected.get(name).copied(),
                    Some(&mut captures),
                );
                &checked
            };
            if let Some(error) = &initializer.error {
                if matches!(
                    error.kind,
                    crate::frontend::phase::Kind::ExecutionOperand(_)
                ) {
                    return Err(error.to_string());
                }
                Some(error)
            } else if let Some((graph, native)) = native
                && let Some(report) = {
                    let matching = |(id, function)| {
                        let (_, winner) = sources.clone().find(|(owner, _)| *owner == id)?;
                        winner.declares_signatures.then_some(())?;
                        native
                            .function_reports()
                            .find_map(|((module, range), report)| {
                                let source = &graph.modules[module];
                                (function == range
                                    && crate::modules::same_source_path(winner.path, &source.path)
                                    && winner.source == source.original_source())
                                .then_some(report)
                            })
                    };
                    initializer.entered_function.and_then(matching).or_else(|| {
                        native.function_reports().next()?;
                        // A module found in a separate search root retains its runtime
                        // execution boundary after an effect in the importing launcher.
                        if self
                            .extension_roots
                            .iter()
                            .any(|root| root != &self.root && start.path.starts_with(root))
                        {
                            return None;
                        }
                        let owner = original.map_or(self, |(_, owner)| owner);
                        let after_output = owner.initializer_contract_after_output(
                            (entry, start.path),
                            start.main_body,
                            |name| {
                                sources.clone().find_map(|(id, source)| {
                                    (source.name == name).then(|| {
                                        initializer_calls::InitializerSource {
                                            module: id,
                                            path: source.path,
                                            declares_signatures: source.declares_signatures,
                                            native: source.checked_module.and_then(|module| {
                                                let original = &graph.modules[module];
                                                (crate::modules::same_source_path(
                                                    source.path,
                                                    &original.path,
                                                ) && source.source == original.original_source())
                                                .then_some((module, native))
                                            }),
                                        }
                                    })
                                })
                            },
                        );
                        after_output.error.is_none().then_some(())?;
                        after_output.entered_function.and_then(matching)
                    })
                }
            {
                Some(report)
            } else if let Some((graph, report)) = native
                && start.main_body
                && start.checked_module == Some(graph.entry)
                && start.source == graph.modules[graph.entry].original_source()
            {
                // Inference can report an unplaceable dependency before the entry.
                // Its position in the report list cannot invalidate a proved operand.
                report.reports().find(|report| {
                    report.entry_operand().is_some_and(|site| {
                        site.module == graph.entry
                            && graph.session.unconditional_module_operand(
                                site.module,
                                site.statement,
                                site.operand,
                            )
                    })
                })
            } else {
                None
            }
        } else {
            None
        };
        contracts()?;
        if let Some(report) = report {
            return Err(report.to_string());
        }
        let mut selected_providers = HashMap::new();
        for (id, source) in sources.clone() {
            if source.has_open_execution && source.is_original_sdk_source() {
                selected_providers
                    .entry(source.name)
                    .or_insert(self.files[id]);
            }
        }
        let selected_provider = |owner: &str| selected_providers.get(owner).copied();
        let ordinary = self.check_execution_with_imports(
            sources
                .clone()
                .filter(|(_, source)| source.check_execution)
                .map(|(id, source)| {
                    (
                        id,
                        source.path,
                        source.has_open_execution,
                        source.linked_exec,
                        source.literal_unit,
                    )
                }),
            captures,
            &selected_provider,
        );
        let files = self.check_run_path_callers(sources, has_file_body);
        match (ordinary, files) {
            (Err(ordinary), Err(files)) => Err(format!("{ordinary}\n{files}")),
            (result, Ok(())) | (Ok(()), result) => result,
        }
    }
}

impl Session {
    pub(crate) fn registered_syntax<'a>(
        slot: &'a mut Option<Self>,
        root: &Path,
        roots: &[PathBuf],
    ) -> Result<&'a mut Self, String> {
        Ok(match slot {
            Some(session) => session,
            slot @ None => slot.insert(Self::with_storage(
                root,
                roots,
                salsa::Storage::default(),
                Some(&|_| false),
            )?),
        })
    }

    /// Refresh the scratch checker's search paths only after the resolver selects a provider.
    /// The same session and seeded files remain in use; roots retain the collector's order.
    pub(crate) fn registered_provider_roots(&mut self, roots: &[PathBuf]) -> Result<(), String> {
        if self.extension_roots.as_slice() == roots {
            return Ok(());
        }
        let project = SystemPathBuf::from(
            self.root
                .to_str()
                .ok_or("module paths must be valid UTF-8")?,
        );
        let mut paths = vec![project.clone()];
        for root in roots {
            let root = root.to_str().ok_or("extension paths must be valid UTF-8")?;
            self.db
                .system
                .fs()
                .create_directory_all(root)
                .map_err(|e| e.to_string())?;
            paths.push(SystemPathBuf::from(root));
        }
        paths.push(project.join("imre/.stdlib-stubs"));
        self.db.settings.search_paths = ty_module_resolver::SearchPathSettings::new(paths)
            .to_search_paths(
                &self.db.system,
                &self.db.vendored,
                &ty_module_resolver::FallibleStrategy,
            )
            .map_err(|e| e.to_string())?;
        self.db
            .settings
            .search_paths
            .try_register_static_roots(&self.db);
        self.extension_roots = roots.to_vec();
        Ok(())
    }

    /// Make the actual selected provider visible before resolving candidate callees.
    /// Sync parent directories too: an earlier level may have looked up a missing package.
    pub(crate) fn seed(&mut self, path: &Path, source: &str) -> Result<(), String> {
        let source = crate::normalize_source(source, crate::SourceKind::DecodedFile)?;
        let text = imre_ast::indentation::prepare(&source);
        self.seed_parser_input(path, &text.text)
    }

    fn seed_parser_input(&mut self, path: &Path, text: &str) -> Result<(), String> {
        let origin = SystemPath::new(path.to_str().ok_or("module paths must be valid UTF-8")?);
        let fs = self.db.system.fs();
        let missing: Vec<_> = origin
            .parent()
            .into_iter()
            .flat_map(SystemPath::ancestors)
            .take_while(|dir| !fs.is_directory(dir))
            .collect();
        fs.write_file_all(origin, text.as_bytes())
            .map_err(|error| error.to_string())?;
        for directory in missing.into_iter().rev() {
            File::sync_path(&mut self.db, directory);
        }
        File::sync_path(&mut self.db, origin);
        Ok(())
    }

    /// Exclude imports that the existing type checker proves unreachable in a selected provider.
    pub(crate) fn registered_unreachable(&self, file: File, range: TextRange) -> bool {
        ty_python_semantic::types::ide_support::unreachable_ranges(
            &self.db,
            self.db.program_file(file),
        )
        .iter()
        .any(|dead| dead.range.contains_range(range))
    }

    pub(crate) fn selected_file(
        &self,
        path: &Path,
    ) -> Result<(File, ParsedModuleRef, ruff_db::source::SourceText), String> {
        let origin = path.to_str().ok_or("module paths must be valid UTF-8")?;
        let file = system_path_to_file(&self.db, origin).map_err(|e| e.to_string())?;
        Ok((
            file,
            self.parsed(file),
            ruff_db::source::source_text(&self.db, file),
        ))
    }
}

/// Validate an initializer at its registration origin. Its checked file can also supply
/// the parser while the caller prepares a runtime-provided initializer.
pub(crate) fn check_native_syntax(
    root: &Path,
    scratch: &mut Option<Session>,
    (checked, layouts): (Option<&crate::modules::SourceGraph>, &[RegisteredLayouts]),
    (name, path, source): &crate::dynamic::ModuleSource<'_>,
    keep_parser: bool,
    is_alternative: impl Fn(&Path) -> bool,
    module_errors: &mut HashMap<PathBuf, Box<crate::dynamic::ModuleSyntaxError>>,
) -> Result<Option<(ParsedModuleRef, Tokens)>, String> {
    let input = imre_ast::indentation::prepare(source);
    let cached = checked.and_then(|graph| {
        let session = &graph.session;
        let module = if name == "__main__" {
            Some(graph.entry)
        } else {
            graph.python_file(name)
        };
        let file = if let Some(id) = module {
            (graph.modules[id].path == *path).then_some(session.files[id])?
        } else {
            session.file_at_path(path, &session.declarations)?
        };
        session
            .file_matches_parser_input(file, &input.text)
            .then_some((session, file))
    });
    let cached = cached.or_else(|| {
        let selected = layouts
            .iter()
            .find_map(|layout| layout.syntax_file(path, &input.text))?;
        // Native syntax diagnostics use only the current file. Once a registered
        // file supplies it, the previous scratch session has no remaining reader.
        *scratch = None;
        Some(selected)
    });
    let (session, file) = if let Some(cached) = cached {
        cached
    } else {
        let session = Session::registered_syntax(scratch, root, &[])?;
        let origin = path.to_str().ok_or("module paths must be valid UTF-8")?;
        let file = session.write_file(origin, &input.text)?;
        (&*session, file)
    };
    let parsed = keep_parser.then(|| session.parsed(file));
    if let Some(prior) = module_errors.get_mut(path) {
        if prior.validate_at_origin && !is_alternative(path) {
            if let Some(error) = session.semantic_syntax_error(file) {
                return Err(Diagnostic::invalid_syntax(file, &error, &error)
                    .display(
                        &(&session.db as &dyn ruff_db::Db),
                        &DisplayDiagnosticConfig::new("imre"),
                    )
                    .to_string());
            }
            return Err(crate::frontend::phase::Diagnostic::at(
                &input.text,
                &prior.range,
                format!("SyntaxError: {}", prior.message),
            )
            .with_path(path)
            .to_string());
        }
        if !prior.parse_error
            && let Some((range, message)) = session.module_binding_error(file, prior.range.start())
        {
            **prior = crate::dynamic::ModuleSyntaxError::new(&input.text, range, message, false);
        }
        return Ok(None);
    }
    if let Some(error) = session.semantic_syntax_error(file) {
        if is_alternative(path) {
            use ruff_python_parser::semantic_errors::SemanticSyntaxErrorKind;
            let (range, message) = session
                .module_binding_error(file, TextSize::new(u32::MAX))
                .filter(|(range, _)| range.start() <= error.range.end())
                .unwrap_or_else(|| {
                    (
                        error.range,
                        match &error.kind {
                            SemanticSyntaxErrorKind::GlobalParameter(name) => {
                                format!("name '{name}' is parameter and global")
                            }
                            SemanticSyntaxErrorKind::NonlocalParameter(name) => {
                                format!("name '{name}' is parameter and nonlocal")
                            }
                            _ => error.to_string(),
                        },
                    )
                });
            module_errors.insert(
                path.clone(),
                Box::new(crate::dynamic::ModuleSyntaxError::new(
                    &input.text,
                    range,
                    message,
                    false,
                )),
            );
        } else {
            return Err(Diagnostic::invalid_syntax(file, &error, &error)
                .display(
                    &(&session.db as &dyn ruff_db::Db),
                    &DisplayDiagnosticConfig::new("imre"),
                )
                .to_string());
        }
        return Ok(None);
    }
    // The caller can release this session before it reads the tokens.
    Ok(parsed
        .filter(|parsed| !parsed.has_syntax_errors() && input.first_issue(None).is_none())
        .map(|parsed| {
            let tokens = session.tokens(&parsed).clone();
            (parsed, tokens)
        }))
}

impl Session {
    pub(crate) fn has_extension_roots(&self) -> bool {
        !self.extension_roots.is_empty()
    }

    pub(crate) fn hint_reads(&self) -> usize {
        self.hint_reads.get()
    }

    pub(crate) fn new(root: &Path, extension_roots: &[PathBuf]) -> Result<Self, String> {
        let storage = salsa::Storage::new(Some(Box::new(|event| {
            if let salsa::EventKind::WillIterateCycle { iteration, .. } = event.kind
                && iteration >= MAX_HINT_CYCLE_ITERATIONS
                && READING_LAYOUT_HINT.get()
            {
                std::panic::resume_unwind(Box::new(LayoutHintLimit));
            }
        })));
        Self::with_storage(root, extension_roots, storage, None)
    }

    /// Initialize the project inputs and rule set over independent Salsa storage.
    fn with_storage(
        root: &Path,
        extension_roots: &[PathBuf],
        storage: salsa::Storage<Database>,
        registered: Option<&dyn Fn(&Path) -> bool>,
    ) -> Result<Self, String> {
        let root = root.to_str().ok_or("module paths must be valid UTF-8")?;
        let system = std::env::current_dir()
            .ok()
            .and_then(|cwd| cwd.to_str().map(SystemPathBuf::from))
            .filter(|cwd| cwd.starts_with("/"))
            .map(|cwd| {
                InMemorySystem::from_memory_fs(MemoryFileSystem::with_current_directory(cwd))
            })
            .unwrap_or_default();
        system
            .fs()
            .create_directory_all(root)
            .map_err(|error| error.to_string())?;
        // The loader reserves this namespace for sealed compiler intrinsics.
        // Give ty its exact public signature without loading the dynamic CPython
        // compatibility implementation or weakening unresolved-import checks.
        let project = SystemPathBuf::from(root);
        let intrinsic = project.join("imre");
        let stdlib_stubs = intrinsic.join(".stdlib-stubs");
        // Keep each paired declaration beside the SDK body that actually won. Other
        // registered sources retain their own interface and normal search precedence.
        let mut sdk_interfaces = Vec::new();
        let mut provider_stub = |name: &'static str| match registered {
            None => project.join(name),
            Some(selected) if selected(&Path::new(name).with_extension("py")) => {
                sdk_interfaces.push(name);
                SystemPath::new(crate::dynamic::BUNDLED_SOURCE_ROOT).join(name)
            }
            Some(_) => stdlib_stubs.join(name),
        };
        for (path, stub) in [
            (
                project.join("imre/_zipimport.pyi"),
                "from zipfile import ZipFile as _ZipFile\ndef open_index(path: str) -> _ZipFile: ...\n",
            ),
            (
                project.join("_imre_tensor.pyi"),
                include_str!("analysis/_imre_tensor.pyi"),
            ),
            (
                project.join("_imre_mock.pyi"),
                "def mark_call_list(values: list, /) -> bool: ...\n",
            ),
            (
                project.join("_imre_doctest.pyi"),
                "def capture_start() -> None: ...\ndef capture_take() -> str: ...\ndef display(value: object, /) -> None: ...\ndef exception_name(exc: BaseException, /) -> str: ...\ndef execute(test: object, debug: bool, optionflags: int = ..., checker: object = ...) -> None: ...\n",
            ),
            (
                provider_stub("hashlib.pyi"),
                include_str!("analysis/hashlib.pyi"),
            ),
            // The pinned typeshed stub admits integer shell flags and the check_output
            // keywords whose conflicts are reported at runtime (see licenses/typeshed.txt).
            (
                provider_stub("subprocess.pyi"),
                include_str!("stubs/subprocess.pyi"),
            ),
            (
                provider_stub("tomli.pyi"),
                "from tomllib import load as load, loads as loads\n",
            ),
            (
                provider_stub("unittest/mock.pyi"),
                include_str!("../stdlib/unittest/mock.pyi"),
            ),
            (
                provider_stub("unidiff.pyi"),
                include_str!("analysis/unidiff.pyi"),
            ),
            (
                provider_stub("tomli_w.pyi"),
                "from typing import Any, BinaryIO\ndef dumps(obj: dict[str, Any]) -> str: ...\ndef dump(obj: dict[str, Any], fp: BinaryIO) -> None: ...\n",
            ),
        ] {
            system
                .fs()
                .write_file_all(path, stub)
                .map_err(|error| error.to_string())?;
        }
        system
            .fs()
            .write_file_all(
                intrinsic.join("__init__.pyi"),
                "from . import json as json, toml as toml\nfrom typing import TypeVar, dataclass_transform\n_T = TypeVar('_T')\n@dataclass_transform(frozen_default=True)\ndef struct(cls: type[_T], /) -> type[_T]: ...\n",
            )
            .map_err(|error| error.to_string())?;
        system
            .fs()
            .write_file_all(
                intrinsic.join("_logging.pyi"),
                include_str!("../stdlib/logging/runtime.pyi"),
            )
            .map_err(|error| error.to_string())?;
        system
            .fs()
            .write_file_all(
                intrinsic.join("toml.pyi"),
                "from typing import TypeVar\n_T = TypeVar(\"_T\")\ndef decode(text: str, schema: type[_T], /) -> _T: ...\n",
            )
            .map_err(|error| error.to_string())?;
        system
            .fs()
            .write_file_all(
                intrinsic.join("json.pyi"),
                "from typing import TypeVar\n_T = TypeVar(\"_T\")\ndef decode(text: str, schema: type[_T], /) -> _T: ...\ndef encode(value: object, /, *, indent: int | None = None, ensure_ascii: bool = True) -> str: ...\n",
            )
            .map_err(|error| error.to_string())?;
        let vendored = ty_vendored::file_system().clone();
        // Ask the same type checker whether each execution builtin's literal name can
        // reach a namespace lookup, including names narrowed by the caller's guards.
        let execution_names = intrinsic.join(".execution-names.pyi");
        system
            .fs()
            .write_file_all(&execution_names, "(\"exec\", \"eval\")\n")
            .map_err(|error| error.to_string())?;
        let external_loader_declarations = stdlib_stubs.join("_frozen_importlib_external.pyi");
        // Based on ty_vendored 0.0.15 (licenses/typeshed.txt). Retain the cache
        // helpers' object parameters when importing updated typeshed declarations.
        system
            .fs()
            .write_file_all(
                &external_loader_declarations,
                include_str!("stubs/_frozen_importlib_external.pyi"),
            )
            .map_err(|e| e.to_string())?;
        // CPython's _simple_enum builds the public enum classes from private member
        // factories. Check callers against typeshed's IntEnum/StrEnum declarations.
        let http = vendored
            .read_to_string("stdlib/http/__init__.pyi")
            .map_err(|e| e.to_string())?;
        system
            .fs()
            .write_file_all(provider_stub("http/__init__.pyi"), http)
            .map_err(|e| e.to_string())?;
        // Refresh from the locked ty_vendored's vendor/typeshed/stdlib/inspect.pyi,
        // retaining the private _sentinel: object declaration for inspect.getattr_static.
        system
            .fs()
            .write_file_all(
                stdlib_stubs.join("inspect.pyi"),
                include_str!("stubs/inspect.pyi"),
            )
            .map_err(|e| e.to_string())?;
        // CPython's POSIX which() accepts a byte search path independently of
        // the command's type. The cross-platform typeshed overloads omit it.
        system
            .fs()
            .write_file_all(
                provider_stub("shutil.pyi"),
                include_str!("stubs/shutil.pyi"),
            )
            .map_err(|error| error.to_string())?;
        let mut settings = ProgramSettings::empty(&vendored);
        settings.python_version.version = crate::version::LANGUAGE;
        let mut roots = vec![SystemPathBuf::from(root)];
        for path in extension_roots {
            let path = path.to_str().ok_or("extension paths must be valid UTF-8")?;
            system
                .fs()
                .create_directory_all(path)
                .map_err(|error| error.to_string())?;
            roots.push(SystemPathBuf::from(path));
        }
        roots.push(stdlib_stubs);
        settings.search_paths = ty_module_resolver::SearchPathSettings::new(roots)
            .to_search_paths(&system, &vendored, &ty_module_resolver::FallibleStrategy)
            .map_err(|error| error.to_string())?;
        // Keep the declaration lints enabled for the source checker. Suppress
        // diagnostics on operations with separately checked runtime semantics
        // before ty expands their types to construct messages.
        let registry = default_lint_registry();
        let mut rules = RuleSelection::from_registry(registry);
        for name in [
            "unsupported-operator",
            "zero-stepsize-in-slice",
            "index-out-of-bounds",
            "unresolved-attribute",
        ] {
            for lint in rule_family(registry, name) {
                rules.disable(lint);
            }
        }
        // Checks ty added after 0.0.15 for behaviour CPython only enforces at run time
        // (TypeError on instantiation) or never (override compatibility). They would
        // send programs that ran natively under the old pin to the general runtime.
        for name in POST_PIN_STATIC_ONLY_RULES {
            rules.disable(registry.get(name).expect("registered ty lint"));
        }
        let db = Database {
            storage,
            files: Files::default(),
            system,
            vendored,
            settings,
            analysis: Arc::new(AnalysisSettings {
                respect_type_ignore_comments: false,
                ..AnalysisSettings::default()
            }),
        };
        db.settings.search_paths.try_register_static_roots(&db);
        // Lowering queries types with lints disabled. Tracking the rules invalidates
        // these cached queries when the full check enables diagnostics.
        DiagnosticRules::new(&db, Arc::default(), Arc::default());
        let execution_names =
            system_path_to_file(&db, &execution_names).map_err(|error| error.to_string())?;
        let external_loader_declarations = system_path_to_file(&db, &external_loader_declarations)
            .map_err(|error| error.to_string())?;
        Ok(Self {
            db,
            files: Vec::new(),
            declarations: Vec::new(),
            sdk_interfaces,
            external_loader_declarations,
            execution_names,
            tuple_spreads: Vec::new(),
            rules: Arc::new(rules),
            root: PathBuf::from(root),
            extension_roots: extension_roots.to_vec(),
            hint_reads: Cell::new(0),
            folded: Vec::new(),
            explicit_check: false,
        })
    }

    /// Make a physical import available to ty without adding a module to the program.
    pub(crate) fn add_declaration_source(
        &mut self,
        path: &Path,
        source: &str,
    ) -> Result<(), String> {
        let path = path.to_str().ok_or("module paths must be valid UTF-8")?;
        let file = self.write_file(path, source)?;
        self.declarations.push(file);
        Ok(())
    }

    /// Parses a normalized source once; semantic checks wait until every import is present.
    pub(crate) fn add(
        &mut self,
        path: &Path,
        source: &str,
        kind: crate::SourceKind,
    ) -> Result<ParsedModuleRef, String> {
        let (parsed, spreads) = self.register_file(path, source, kind)?;
        self.tuple_spreads.push(spreads);
        Ok(parsed)
    }

    fn register_file(
        &mut self,
        path: &Path,
        source: &str,
        kind: crate::SourceKind,
    ) -> Result<(ParsedModuleRef, HashMap<TextSize, usize>), String> {
        Self::with_checked_input(path, source, |path, input| {
            let file = self.write_file(path, &input.text)?;
            let checked = Self::checked_parse(&self.db, self.parsed(file), path, source, input, kind)?;
            self.files.push(file);
            Ok(checked)
        })
    }

    fn with_checked_input<T>(
        path: &Path,
        source: &str,
        check: impl FnOnce(&str, &imre_ast::indentation::Source<'_>) -> Result<T, String>,
    ) -> Result<T, String> {
        let path = path.to_str().ok_or("module paths must be valid UTF-8")?;
        let input = imre_ast::indentation::prepare(source);
        check_source_complexity(&input.text).map_err(|error| format!("{path}: {error}"))?;
        check(path, &input)
    }

    fn checked_parse(
        db: &dyn ruff_db::Db,
        parsed: ParsedModuleRef,
        path: &str,
        source: &str,
        input: &imre_ast::indentation::Source<'_>,
        kind: crate::SourceKind,
    ) -> Result<(ParsedModuleRef, HashMap<TextSize, usize>), String> {
        if let Some(issue) = input.first_issue(parsed.errors().first()) {
            return Err(format!("{path}: {issue}"));
        }
        if let Some(error) = parsed.errors().first() {
            return Err(format!("{path}: {error}"));
        }
        check_scope_syntax(source, parsed.syntax(), None)
            .map_err(|error| format!("{path}:{error}"))?;
        let tokens = parsed.tokens(db);
        check_handler_count(tokens).map_err(|error| format!("{path}: {error}"))?;
        // Source files additionally restrict form feeds in suite and replacement-field indentation.
        if kind != crate::SourceKind::Command {
            check_form_feeds(source, tokens)
                .map_err(|error| format!("{path}: {error}"))?;
        }
        let mut limits = SuiteLimits {
            tokens,
            scope_start: TextSize::default(),
            active_managers: 0,
            error: None,
        };
        limits.visit_body(&parsed.syntax().body);
        if let Some(error) = limits.error {
            return Err(format!("{path}: {error}"));
        }
        let spreads = if tokens
            .iter()
            .any(|token| token.kind() == TokenKind::Star)
        {
            tuple_displays::check(&parsed.syntax().body).map_err(|(node, reason)| {
                format!(
                    "{path}:{}",
                    crate::frontend::diagnostic_message(source, node, reason)
                )
            })?
        } else {
            HashMap::new()
        };
        inferred_shapes::check(&parsed.syntax().body, tokens.len())
            .map_err(|error| format!("{path}: {error}"))?;
        Ok((parsed, spreads))
    }

    fn semantic_syntax_error(
        &self,
        file: File,
    ) -> Option<ruff_python_parser::semantic_errors::SemanticSyntaxError> {
        ty_python_core::semantic_index(&self.db, self.db.program_file(file))
            .semantic_syntax_errors()
            .iter()
            .find(|error| !class_cell::binds_nonlocal(&self.db, file, error))
            .cloned()
    }

    pub(crate) fn has_valid_semantic_syntax(&self, module: usize) -> bool {
        self.semantic_syntax_error(self.files[module]).is_none()
    }

    /// Binding errors can precede a misplaced future import or an unreachable pattern.
    /// Ask the symbol table which declaration conflicts with an earlier use.
    fn module_binding_error(&self, file: File, before: TextSize) -> Option<(TextRange, String)> {
        use ruff_python_ast::find_node::covering_node;
        use ruff_python_parser::semantic_errors::SemanticSyntaxErrorKind;

        let parsed = self.parsed(file);
        let root = parsed.syntax().into();
        let index = ty_python_core::semantic_index(&self.db, self.db.program_file(file));
        index
            .semantic_syntax_errors()
            .iter()
            .filter_map(|error| {
                let (name, start, directive) = match &error.kind {
                    SemanticSyntaxErrorKind::LoadBeforeGlobalDeclaration { name, start } => {
                        (name, *start, "global")
                    }
                    SemanticSyntaxErrorKind::LoadBeforeNonlocalDeclaration { name, start } => {
                        (name, *start, "nonlocal")
                    }
                    SemanticSyntaxErrorKind::AwaitOutsideAsyncFunction(
                        ruff_python_parser::semantic_errors::AwaitOutsideAsyncFunctionKind::Await,
                    ) if error.range.start() < before => {
                        let enclosed = covering_node(root, error.range)
                            .find_first(|node| {
                                matches!(node, ruff_python_ast::AnyNodeRef::StmtFunctionDef(_))
                            })
                            .is_ok();
                        return Some((
                            error.range,
                            if enclosed {
                                "'await' outside async function"
                            } else {
                                "'await' outside function"
                            }
                            .to_owned(),
                        ));
                    }
                    SemanticSyntaxErrorKind::GlobalParameter(name)
                    | SemanticSyntaxErrorKind::NonlocalParameter(name)
                        if error.range.start() < before =>
                    {
                        let statement = covering_node(root, error.range)
                            .find_first(|node| {
                                matches!(
                                    node,
                                    ruff_python_ast::AnyNodeRef::StmtGlobal(_)
                                        | ruff_python_ast::AnyNodeRef::StmtNonlocal(_)
                                )
                            })
                            .ok()?
                            .node();
                        let directive =
                            if matches!(statement, ruff_python_ast::AnyNodeRef::StmtGlobal(_)) {
                                "global"
                            } else {
                                "nonlocal"
                            };
                        return Some((
                            statement.range(),
                            format!("name '{name}' is parameter and {directive}"),
                        ));
                    }
                    SemanticSyntaxErrorKind::YieldOutsideFunction(kind)
                        if error.range.start() < before =>
                    {
                        return Some((error.range, format!("'{kind}' outside function")));
                    }
                    _ => return None,
                };
                if start >= before {
                    return None;
                }
                let declaration = covering_node(root, TextRange::empty(start))
                    .find_first(|node| {
                        matches!(
                            node,
                            ruff_python_ast::AnyNodeRef::StmtGlobal(_)
                                | ruff_python_ast::AnyNodeRef::StmtNonlocal(_)
                        )
                    })
                    .ok()?
                    .node();
                let names = match declaration {
                    ruff_python_ast::AnyNodeRef::StmtGlobal(stmt) => &stmt.names,
                    ruff_python_ast::AnyNodeRef::StmtNonlocal(stmt) => &stmt.names,
                    _ => return None,
                };
                let identifier = names.iter().find(|n| n.start() == start)?;
                let scope = index.expression_scope_id(identifier);
                let place = index.place_table(scope).symbol_id(name)?.into();
                let bound = index
                    .use_def_map(&self.db, scope)
                    .definitions_with_usage()
                    .any(|(_, def, _)| {
                        def.place(&self.db) == place
                            && def.focus_range(&self.db, &parsed).start() < start
                    });
                let use_kind = if bound {
                    "assigned to before"
                } else {
                    "used prior to"
                };
                Some((
                    declaration.range(),
                    format!("name '{name}' is {use_kind} {directive} declaration"),
                ))
            })
            .min_by_key(|(range, _)| range.start())
    }

    /// Width proved before ty expands the display's field types.
    pub(crate) fn tuple_spread_width(&self, module: usize, start: TextSize) -> Option<usize> {
        self.tuple_spreads.get(module)?.get(&start).copied()
    }

    /// Only modules with statically proved starred tuple fields can need the
    /// corresponding exact list-subscript diagnostic site.
    pub(crate) fn has_tuple_spreads(&self, module: usize) -> bool {
        !self.tuple_spreads[module].is_empty()
    }

    fn write_file(&mut self, path: &str, source: &str) -> Result<File, String> {
        self.seed_parser_input(Path::new(path), source)?;
        system_path_to_file(&self.db, path).map_err(|error| error.to_string())
    }

    pub(crate) fn matches_parser_input(&self, module: usize, text: &str) -> bool {
        self.file_matches_parser_input(self.files[module], text)
    }

    /// Find a physical path among the files registered for this check.
    fn file_at_path(&self, path: &Path, files: &[File]) -> Option<File> {
        files.iter().copied().find(|file| {
            file.path(&self.db)
                .as_system_path()
                .is_some_and(|origin| origin.as_std_path() == path)
        })
    }

    /// Pair a guarded declaration with the selected implementation's adjacent stub.
    pub(crate) fn guarded_stub(
        &self,
        implementation: &Path,
        declarations: &[(PathBuf, PathBuf, String)],
        inputs: &mut crate::SourceInputs,
        fs: &mut crate::watch::FileSystem<'_>,
    ) -> Option<File> {
        let stub = implementation.with_extension("pyi");
        if let Some(file) = self.file_at_path(&stub, &self.declarations) {
            return Some(file);
        }
        let mut stubs = declarations
            .iter()
            .filter(|(path, _, _)| path.extension().is_some_and(|ext| ext == "pyi"))
            .peekable();
        stubs.peek()?;
        let resolved = fs.canonicalize(&stub).ok();
        let matched = resolved.as_ref().and_then(|identity| {
            let (path, _, _) = stubs.find(|(_, seen, _)| seen == identity)?;
            self.file_at_path(path, &self.declarations)
        });
        inputs.declared_file_resolutions.push((stub, resolved));
        matched
    }

    /// Borrow the declaration's indexed syntax while its physical parser input still matches.
    pub(crate) fn declaration_parser(
        &self,
        path: &Path,
        parser_input: &str,
    ) -> Option<ParsedModuleRef> {
        let file = self.file_at_path(path, &self.declarations)?;
        self.file_matches_parser_input(file, parser_input)
            .then(|| self.parsed(file))
            .filter(|parsed| !parsed.has_syntax_errors())
    }

    fn file_matches_parser_input(&self, file: File, text: &str) -> bool {
        ruff_db::source::source_text(&self.db, file).as_str() == text
    }

    fn parsed(&self, file: File) -> ParsedModuleRef {
        self.parsed_program_file(self.db.program_file(file))
    }

    /// ty may defer a module's tokens and reparse its file on first use.
    pub(crate) fn tokens<'a>(&self, parsed: &'a ParsedModuleRef) -> &'a Tokens {
        parsed.tokens(&self.db)
    }

    fn parsed_program_file(&self, file: ProgramFile<'_>) -> ParsedModuleRef {
        ruff_db::parsed::parsed_module(&self.db, file.python_file(&self.db)).load(&self.db)
    }

    /// Resolve a source offset with the cached line index for the defining module.
    pub(crate) fn source_line(&self, module: usize, offset: TextSize) -> u32 {
        ruff_db::source::line_index(&self.db, self.files[module])
            .line_index(offset)
            .get() as u32
    }

    /// The physical line and its starting byte offset in the checked source.
    pub(crate) fn source_line_start(
        &self,
        module: usize,
        source: &str,
        offset: TextSize,
    ) -> (u32, TextSize) {
        let index = ruff_db::source::line_index(&self.db, self.files[module]);
        let line = index.line_index(offset);
        (line.get() as u32, index.line_start(line, source))
    }

    /// Refresh the semantic AST after a source rewrite that preserves byte offsets.
    /// Record the folded body of a module whose statements Imre addresses by index.
    pub(crate) fn set_folded(&mut self, module: usize, body: Option<Arc<ruff_python_ast::ModModule>>) {
        if self.folded.len() <= module {
            self.folded.resize(module + 1, None);
        }
        self.folded[module] = body;
    }

    /// The module-level statements Imre's statement indices address.
    pub(crate) fn module_suite<'a>(
        &'a self,
        module: usize,
        parsed: &'a ParsedModuleRef,
    ) -> &'a [Stmt] {
        match self.folded.get(module) {
            Some(Some(folded)) => &folded.body,
            _ => parsed.suite(),
        }
    }

    pub(crate) fn replace_source(
        &mut self,
        module: usize,
        source: String,
    ) -> Result<ParsedModuleRef, String> {
        let source =
            match imre_ast::indentation::parser_source(&source).map_err(|e| e.to_string())? {
                std::borrow::Cow::Borrowed(_) => source,
                std::borrow::Cow::Owned(input) => input,
            };
        let file = self.files[module];
        let original = ruff_db::source::source_text(&self.db, file);
        let value = original.with_text(source, &Default::default());
        file.set_source_text_override(&mut self.db).to(Some(value));
        Ok(self.parsed(file))
    }

    /// Start diagnostics with independent rules and Salsa storage. Every file has already
    /// passed the loader's preflight in this snapshot.
    pub(crate) fn diagnostic_copy(&self) -> Result<Self, String> {
        self.copy_for_diagnostics(None)
    }

    /// Track the exact suites excluded by the selected entry profile for cross-file diagnostics.
    /// Module IDs must belong to this session, and ranges must come from the profile's
    /// excluded suites rather than a broader function or module span. Salsa tracks the
    /// resulting path-based map so changing or copying the profile invalidates the proof.
    pub(crate) fn set_profile_exclusions(
        &mut self,
        exclusions: impl IntoIterator<Item = (usize, Vec<TextRange>)>,
    ) {
        let exclusions = exclusions
            .into_iter()
            .filter(|(_, ranges)| !ranges.is_empty())
            .map(|(module, ranges)| {
                (
                    self.files[module].path(&self.db).as_str().to_owned(),
                    ranges,
                )
            })
            .collect();
        DiagnosticRules::get(&self.db)
            .set_profile_exclusions(&mut self.db)
            .to(Arc::new(exclusions));
    }

    fn copy_profile_exclusions_from(&mut self, source: &Self) {
        let exclusions =
            Arc::clone(DiagnosticRules::get(&source.db).profile_exclusions(&source.db));
        DiagnosticRules::get(&self.db)
            .set_profile_exclusions(&mut self.db)
            .to(exclusions);
    }

    /// Check a prospective function against the source typing rules before an
    /// unresolved signature can acquire a new registered entry.
    pub(crate) fn registered_body_checks(&self) -> Result<RegisteredBodyChecks, String> {
        let mut db = Database {
            storage: salsa::Storage::default(),
            files: Files::default(),
            ..self.db.clone()
        };
        db.settings.search_paths.try_register_static_roots(&db);
        DiagnosticRules::new(
            &db,
            Arc::clone(&REGISTERED_BODY_RULES),
            Arc::clone(DiagnosticRules::get(&self.db).profile_exclusions(&self.db)),
        );
        // Source rewrites belong to the owning Salsa database. Imports without
        // an override already read their selected bytes from the shared filesystem.
        for &original in self.files.iter().chain(&self.declarations) {
            if let Some(text) = original.source_text_override(&self.db) {
                let file = system_path_to_file(&db, original.path(&self.db).as_str())
                    .map_err(|error| error.to_string())?;
                file.set_source_text_override(&mut db)
                    .to(Some(text.clone()));
            }
        }
        Ok(RegisteredBodyChecks(db))
    }

    pub(crate) fn use_registered_body_rules(&mut self) {
        DiagnosticRules::get(&self.db)
            .set_rules(&mut self.db)
            .to(Arc::clone(&REGISTERED_BODY_RULES));
    }

    pub(crate) fn uses_registered_body_rules(&self) -> bool {
        Arc::ptr_eq(
            DiagnosticRules::get(&self.db).rules(&self.db),
            &REGISTERED_BODY_RULES,
        )
    }

    pub(crate) fn current_registered_source_errors(
        &self,
        module: usize,
    ) -> Option<Vec<RegisteredSourceError>> {
        self.uses_registered_body_rules()
            .then(|| self.db.registered_source_errors(self.files[module]))
    }

    fn copy_for_diagnostics(&self, script_entry: Option<File>) -> Result<Self, String> {
        let mut copy = Self::with_storage(
            &self.root,
            &self.extension_roots,
            salsa::Storage::default(),
            script_entry.map(|_| &(|_: &Path| false) as &dyn Fn(&Path) -> bool),
        )?;
        copy.explicit_check = self.explicit_check;
        for &file in &self.files {
            let path = file
                .path(&self.db)
                .as_system_path()
                .expect("first-party source");
            let source = ruff_db::source::source_text(&self.db, file);
            let file = if Some(file) == script_entry {
                let entry = path.parent().unwrap().join("<__main__>.py");
                copy.write_file(entry.as_str(), source.as_str())?
            } else {
                copy.write_file(path.as_str(), source.as_str())?
            };
            copy.files.push(file);
        }
        let exclusions = DiagnosticRules::get(&self.db).profile_exclusions(&self.db);
        let copied = self
            .files
            .iter()
            .enumerate()
            .filter_map(|(module, file)| {
                exclusions
                    .get(file.path(&self.db).as_str())
                    .cloned()
                    .map(|ranges| (module, ranges))
            })
            .collect::<Vec<_>>();
        copy.set_profile_exclusions(copied);
        for &file in &self.declarations {
            let path = file
                .path(&self.db)
                .as_system_path()
                .expect("physical declaration");
            let source = ruff_db::source::source_text(&self.db, file);
            copy.add_declaration_source(path.as_std_path(), source.as_str())?;
        }
        Ok(copy)
    }

    /// Visit the ordinary single-name stores owned by this physical function. A
    /// guarded store needs its enclosing suite, which the scope index does not retain.
    pub(crate) fn plain_function_stores(
        &self,
        module: usize,
        function: &ruff_python_ast::StmtFunctionDef,
        mut store: impl FnMut(&str, &Expr) -> Option<()>,
    ) -> Option<()> {
        use ty_python_core::definition::{BindingsOwner, DefinitionKind};
        use ty_python_core::scope::{NodeWithScopeKind, NodeWithScopeRef};

        let file = self.files[module];
        let index = ty_python_core::semantic_index(&self.db, self.db.program_file(file));
        let scope = index.try_node_scope(NodeWithScopeRef::Function(function))?;
        let NodeWithScopeKind::Function(owner) = index.scope(scope).node() else {
            return None;
        };
        let parsed = self.parsed(file);
        // A folded module's function is a clone of ty's node with the same range.
        if owner.node(&parsed).range() != function.range() {
            return None;
        }
        for (_, definition, _) in index.use_def_map(&self.db, scope).definitions_with_usage() {
            match definition.kind(&self.db) {
                DefinitionKind::Assignment(a) if a.owner() == BindingsOwner::Definition => {
                    store(
                        a.target(&parsed).as_name_expr()?.id.as_str(),
                        a.value(&parsed),
                    )?;
                }
                DefinitionKind::AnnotatedAssignment(a) if a.has_value() => return None,
                _ => {}
            }
        }
        Some(())
    }

    pub(crate) fn is_generator_definition(
        &self,
        module: usize,
        function: &ruff_python_ast::StmtFunctionDef,
    ) -> bool {
        self.indexed_generator(self.files[module], function) == Some(true)
    }

    /// Suspension in an eager child belongs to its physical coroutine. The semantic
    /// index already distinguishes that child from a separately resumed generator.
    pub(crate) fn coroutine_uses_async_iteration(
        &self,
        module: usize,
        function: &ruff_python_ast::StmtFunctionDef,
    ) -> bool {
        use ty_python_core::definition::DefinitionKind;
        use ty_python_core::scope::{NodeWithScopeKind, NodeWithScopeRef};

        fn has_pull(
            db: &Database,
            index: &ty_python_core::SemanticIndex,
            scope: FileScopeId,
        ) -> bool {
            index
                .use_def_map(db, scope)
                .definitions_with_usage()
                .any(|(_, definition, _)| match definition.kind(db) {
                    DefinitionKind::For(binding) => binding.is_async(),
                    DefinitionKind::Comprehension(binding) => binding.is_async(),
                    _ => false,
                })
                || index.child_scopes(scope).any(|(child, declaration)| {
                    child.is_async_comprehension(index)
                        && !matches!(
                            declaration.node(),
                            NodeWithScopeKind::GeneratorExpression(_)
                        )
                        && has_pull(db, index, child)
                })
        }

        let index =
            ty_python_core::semantic_index(&self.db, self.db.program_file(self.files[module]));
        index
            .try_node_scope(NodeWithScopeRef::Function(function))
            .is_some_and(|scope| {
                !scope.is_generator_function(index) && has_pull(&self.db, index, scope)
            })
    }

    fn indexed_generator(
        &self,
        file: File,
        function: &ruff_python_ast::StmtFunctionDef,
    ) -> Option<bool> {
        let index = ty_python_core::semantic_index(&self.db, self.db.program_file(file));
        index
            .try_node_scope(ty_python_core::scope::NodeWithScopeRef::Function(function))
            .map(|scope| scope.is_generator_function(index))
    }

    pub(crate) fn bound_module_names(&self, module: usize) -> Vec<String> {
        let index =
            ty_python_core::semantic_index(&self.db, self.db.program_file(self.files[module]));
        index
            .place_table(ty_python_core::scope::FileScopeId::global())
            .symbols()
            .filter(|symbol| symbol.is_bound())
            .map(|symbol| symbol.name().to_string())
            .collect()
    }

    /// Every write reaching this symbol must be a plain top-level function declaration.
    pub(crate) fn module_function_declarations(&self, module: usize, name: &str) -> bool {
        let file = self.files[module];
        let index = ty_python_core::semantic_index(&self.db, self.db.program_file(file));
        let scope = FileScopeId::global();
        let Some(symbol) = index.place_table(scope).symbol_id(name) else {
            return false;
        };
        let parsed = self.parsed(file);
        index
            .use_def_map(&self.db, scope)
            .reachable_symbol_bindings(symbol)
            .all(|binding| {
                binding.binding.is_undefined_or(|def| {
                    let ty_python_core::definition::DefinitionKind::Function(def) =
                        def.kind(&self.db)
                    else {
                        return false;
                    };
                    let f = def.node(&parsed);
                    crate::frontend::fixed_frame_entry(f)
                        && f.parameters.kwonlyargs.is_empty()
                        && f.parameters
                            .iter_non_variadic_params()
                            .all(|p| p.default.is_none())
                        && parsed
                            .syntax()
                            .body
                            .binary_search_by_key(&f.start(), Ranged::start)
                            .is_ok()
                })
            })
    }

    /// Return the class sites whose decorator uses a selected module binding.
    pub(crate) fn classes_with_module_decorator(
        &self,
        module: usize,
        parsed: &ParsedModuleRef,
        selected: impl Fn(&Expr) -> bool,
    ) -> std::collections::HashSet<TextSize> {
        use ty_python_core::scope::{NodeWithScopeKind, ScopeKind};
        let index =
            ty_python_core::semantic_index(&self.db, self.db.program_file(self.files[module]));
        let applies = |decorator: &ruff_python_ast::Decorator| {
            let target = match &decorator.expression {
                Expr::Call(call) => &*call.func,
                expression => expression,
            };
            if !selected(target) {
                return false;
            }
            let mut root = target;
            while let Expr::Attribute(attribute) = root {
                root = &attribute.value;
            }
            let Some(name) = root.as_name_expr() else {
                return false;
            };
            let scope = index.expression_scope_id(root);
            let table = index.place_table(scope);
            let Some(symbol) = table.symbol_id(name.id.as_str()) else {
                return false;
            };
            index.symbol_resolves_to_global_scope(symbol, scope)
                || index.scope(scope).kind() == ScopeKind::Class
                    && table.symbol(symbol).is_local()
                    && index
                        .try_expression_use_id(root.into())
                        .is_some_and(|use_id| {
                            index
                                .use_def_map(&self.db, scope)
                                .bindings_at_use(use_id)
                                .any(|binding| binding.binding.definition().is_none())
                        })
        };
        index
            .scope_ids()
            .filter_map(|scope| {
                let NodeWithScopeKind::Class(class) = scope.node(&self.db) else {
                    return None;
                };
                let class = class.node(parsed);
                class
                    .decorator_list
                    .iter()
                    .any(applies)
                    .then_some(class.start())
            })
            .collect()
    }

    /// A module import with no lexical readers still executes. Conservatively
    /// include reads in every nested scope, even when the name is shadowed.
    pub(crate) fn unread_imports(
        &self,
        module: usize,
        suite: &[Stmt],
        entry: bool,
    ) -> HashSet<TextRange> {
        let mut candidates = Vec::new();
        for stmt in suite {
            match stmt {
                Stmt::Import(import) => candidates.extend(
                    import
                        .names
                        .iter()
                        .map(|alias| (std::slice::from_ref(alias), alias.range())),
                ),
                // IMPORT_FROM reads the complete fromlist. Imported modules
                // can re-export these names even without a local reader.
                Stmt::ImportFrom(import)
                    if entry
                        && import
                            .module
                            .as_ref()
                            .is_none_or(|m| m.as_str() != "__future__")
                        && import.names.iter().all(|a| a.name.as_str() != "*") =>
                {
                    candidates.push((import.names.as_slice(), stmt.range()));
                }
                _ => {}
            }
        }
        if candidates.is_empty() {
            return HashSet::new();
        }
        let index =
            ty_python_core::semantic_index(&self.db, self.db.program_file(self.files[module]));
        for scope in index.scope_ids() {
            let table = index.place_table(scope.file_scope_id(&self.db));
            candidates.retain(|(aliases, _)| {
                aliases.iter().all(|a| {
                    let name = a.asname.as_ref().unwrap_or(&a.name).as_str();
                    table
                        .symbol_id(name.split('.').next().unwrap())
                        .is_none_or(|id| !table.symbol(id).is_used())
                })
            });
            if candidates.is_empty() {
                break;
            }
        }
        candidates.into_iter().map(|(_, range)| range).collect()
    }

    /// Only an assignment through an explicit global can replace the module's binding.
    pub(crate) fn nested_global_writes(
        &self,
        module: usize,
        tokens: &Tokens,
    ) -> std::collections::HashSet<String> {
        if !tokens.iter().any(|token| token.kind() == TokenKind::Global) {
            return Default::default();
        }
        let index =
            ty_python_core::semantic_index(&self.db, self.db.program_file(self.files[module]));
        index
            .scope_ids()
            .map(|scope| scope.file_scope_id(&self.db))
            .filter(|scope| !scope.is_global())
            .flat_map(|scope| index.place_table(scope).symbols())
            .filter(|symbol| symbol.is_global() && symbol.is_bound())
            .map(|symbol| symbol.name().to_string())
            .collect()
    }

    /// An unused declaration in a top-level function cannot change a closure's binding.
    pub(crate) fn unused_global_declaration(
        &self,
        module: usize,
        name: &ruff_python_ast::Identifier,
    ) -> bool {
        let index =
            ty_python_core::semantic_index(&self.db, self.db.program_file(self.files[module]));
        index.try_expression_scope_id(name).is_some_and(|scope| {
            index
                .parent_scope_id(scope)
                .is_some_and(FileScopeId::is_global)
                && index
                    .place_table(scope)
                    .symbol_by_name(name.as_str())
                    .is_some_and(|symbol| {
                        symbol.is_global() && !symbol.is_bound() && !symbol.is_used()
                    })
        })
    }

    pub(crate) fn explicitly_global(&self, module: usize, target: &Expr) -> bool {
        let Expr::Name(name) = target else {
            return false;
        };
        let index =
            ty_python_core::semantic_index(&self.db, self.db.program_file(self.files[module]));
        index.try_expression_scope_id(target).is_some_and(|scope| {
            let table = index.place_table(scope);
            table
                .symbol_id(name.id.as_str())
                .is_some_and(|id| table.symbol(id).is_global())
        })
    }

    fn sole_binding(
        &self,
        module: usize,
        expression: &Expr,
    ) -> Option<ty_python_core::definition::Definition<'_>> {
        self.hint_reads.set(self.hint_reads.get() + 1);
        self.reaching_binding(module, expression)
    }

    fn reaching_binding(
        &self,
        module: usize,
        expression: &Expr,
    ) -> Option<ty_python_core::definition::Definition<'_>> {
        self.file_binding(self.files[module], expression)
    }

    fn file_binding(
        &self,
        file: File,
        expression: &Expr,
    ) -> Option<ty_python_core::definition::Definition<'_>> {
        shipped_exports::binding_at_use(&self.db, file, expression)
    }

    pub(crate) fn reads_parameter(&self, module: usize, expr: &Expr) -> bool {
        let file = self.files[module];
        self.parameter_read(file, &self.parsed(file), expr)
            .is_some()
    }

    /// The read must reach one assignment in this method's defining class.
    pub(crate) fn class_assignment_value<'a>(
        &self,
        class: crate::modules::DefinitionId,
        expression: &Expr,
        parsed: &'a ParsedModuleRef,
    ) -> Option<&'a Expr> {
        expression.as_name_expr()?;
        let def = self.reaching_binding(class.module, expression)?;
        let owner = def.scope(&self.db).node(&self.db).as_class()?.node(parsed);
        // A folded module addresses a clone of the class statement with the same range.
        if owner.range()
            != self
                .module_suite(class.module, parsed)
                .get(class.statement)?
                .as_class_def_stmt()?
                .range()
        {
            return None;
        }
        let ty_python_core::definition::DefinitionKind::Assignment(assign) = def.kind(&self.db)
        else {
            return None;
        };
        assign.unpack().is_none().then(|| assign.value(parsed))
    }

    /// Fold a local import only while that statement is the sole binding reaching this read.
    pub(crate) fn has_import_binding(
        &self,
        module: usize,
        expression: &Expr,
        alias: TextRange,
        parsed: &ParsedModuleRef,
    ) -> bool {
        self.sole_binding(module, expression)
            .is_some_and(|def| def.kind(&self.db).target_range(parsed) == alias)
    }

    /// Check the reaching declaration of the original callee. A forwarded call can
    /// reuse an original call's index while substituting a different function.
    pub(crate) fn original_callee_is_annotated_parameter(
        &self,
        module: usize,
        call: &ruff_python_ast::ExprCall,
        operand: TextRange,
        parsed: &ParsedModuleRef,
    ) -> Option<bool> {
        let index =
            ty_python_core::semantic_index(&self.db, self.db.program_file(self.files[module]));
        index.try_expression_scope_id(&ruff_python_ast::ExprRef::Call(call))?;
        let ruff_python_ast::AnyRootNodeRef::Expr(Expr::Call(original)) =
            parsed.get_by_index(call.node_index.load())
        else {
            return None;
        };
        (original.range() == call.range()
            && original.func == call.func
            && original.arguments.range().contains_range(operand))
            .then(|| self.sole_binding(module, &original.func).is_some_and(|def| {
                matches!(def.kind(&self.db), ty_python_core::definition::DefinitionKind::Parameter(p)
                    if p.annotation(parsed).is_some())
            }))
    }

    /// Only eager global reads with no reaching definition can fall back to a builtin here.
    pub(crate) fn is_unbound_module_read(&self, module: usize, expression: &Expr) -> bool {
        self.hint_reads.set(self.hint_reads.get() + 1);
        let index =
            ty_python_core::semantic_index(&self.db, self.db.program_file(self.files[module]));
        let global = ty_python_core::FileScopeId::global();
        if index.try_expression_scope_id(expression) != Some(global) {
            return false;
        }
        let Some(use_id) = index.try_expression_use_id(expression.into()) else {
            return false;
        };
        index
            .use_def_map(&self.db, global)
            .bindings_at_use(use_id)
            .all(|binding| binding.binding.definition().is_none())
    }

    /// A sole local import writes a Python binding without invalidating another checked layout.
    pub(crate) fn sole_local_import(
        &self,
        module: usize,
        statement: &ruff_python_ast::Stmt,
    ) -> bool {
        let aliases = match statement {
            ruff_python_ast::Stmt::Import(import) => &import.names,
            ruff_python_ast::Stmt::ImportFrom(import) => &import.names,
            _ => return false,
        };
        let file = self.db.program_file(self.files[module]);
        let index = ty_python_core::semantic_index(&self.db, file);
        aliases.iter().all(|alias| {
            let Some(binding) = index.try_definition(&self.db, alias) else {
                return false;
            };
            let scope = binding.file_scope(&self.db);
            let place = binding.place(&self.db);
            place
                .as_symbol()
                .is_some_and(|id| index.place_table(scope).symbol(id).is_local())
                && index
                    .use_def_map(&self.db, scope)
                    .definitions_with_usage()
                    .all(|(_, other, _)| other == binding || other.place(&self.db) != place)
        })
    }

    /// Resolve a module alias at the expression that reads it.
    pub(crate) fn module_name_at(&self, module: usize, expression: &Expr) -> Option<&str> {
        self.module_name_in_file(self.files[module], expression)
    }

    /// Resolve the module type at a use in an indexed file.
    fn module_name_in_file(&self, file: File, expression: &Expr) -> Option<&str> {
        let model = SemanticModel::new(&self.db, self.db.program_file(file));
        let ty_python_semantic::types::Type::ModuleLiteral(owner) =
            expression.inferred_type(&model)?
        else {
            return None;
        };
        Some(owner.module(&self.db).name(&self.db).as_str())
    }

    /// The typeshed stub source ty resolves for a standard-library module imported by `module`.
    pub(crate) fn stdlib_stub(&self, module: usize, name: &str) -> Option<String> {
        let model = SemanticModel::new(&self.db, self.db.program_file(self.files[module]));
        let file = model.resolve_module(Some(name), 0)?.file(&self.db)?;
        file.path(&self.db)
            .is_vendored_path()
            .then(|| ruff_db::source::source_text(&self.db, file).as_str().to_owned())
    }

    pub(crate) fn is_stdlib_module(&self, module: usize, expression: &Expr, name: &str) -> bool {
        self.hint_reads.set(self.hint_reads.get() + 1);
        self.module_name_at(module, expression) == Some(name)
    }

    /// Resolve a module expression in a selected provider's indexed file.
    pub(crate) fn registered_module_is(&self, file: File, expression: &Expr, name: &str) -> bool {
        self.module_name_in_file(file, expression) == Some(name)
    }

    /// Collect cheap importer/executor alias spellings from this selected file's indexed bindings.
    /// A spelling is only a site prefilter; it confers no semantic identity.
    pub(crate) fn registered_import_aliases(&self, file: File) -> HashSet<String> {
        use ty_python_core::definition::DefinitionKind;
        let index = ty_python_core::semantic_index(&self.db, self.db.program_file(file));
        let parsed = self.parsed(file);
        let mut aliases = HashSet::new();
        for scope in index.scope_ids() {
            for (_, definition, _) in index
                .use_def_map(&self.db, scope.file_scope_id(&self.db))
                .definitions_with_usage()
            {
                let DefinitionKind::ImportFrom(import) = definition.kind(&self.db) else {
                    continue;
                };
                let alias = import.alias(&parsed);
                if matches!(alias.name.as_str(), "import_module" | "__import__" | "exec") {
                    aliases.insert(alias.asname.as_ref().unwrap_or(&alias.name).to_string());
                }
            }
        }
        aliases
    }

    /// Select an importer or executor by its exact resolved vendored definition at this use.
    pub(crate) fn registered_import_function(
        &self,
        file: File,
        expression: &Expr,
    ) -> Option<RegisteredImportFunction> {
        let model = SemanticModel::new(&self.db, self.db.program_file(file));
        let ty = expression.inferred_type(&model)?;
        if is_stdlib_function_type(&model, ty, "importlib", "import_module") {
            Some(RegisteredImportFunction::ImportModule)
        } else if is_stdlib_function_type(&model, ty, "builtins", "__import__") {
            Some(RegisteredImportFunction::BuiltinImport)
        } else if execution::ExecutionIntrinsic::resolve(&model, expression)
            == Some(execution::ExecutionIntrinsic::Exec)
        {
            Some(RegisteredImportFunction::BuiltinExec)
        } else {
            None
        }
    }

    /// Only the stdlib function can add a literal dependency, even if a local shares its spelling.
    pub(crate) fn is_stdlib_function(
        &self,
        module: usize,
        expression: &Expr,
        owner: &str,
        name: &str,
    ) -> bool {
        self.hint_reads.set(self.hint_reads.get() + 1);
        let model = SemanticModel::new(&self.db, self.db.program_file(self.files[module]));
        resolves_to_stdlib_function(&model, expression, owner, name)
    }

    /// Recognize the sealed regex receiver even when its pattern cannot be lowered statically.
    pub(crate) fn is_regex_pattern(&self, module: usize, expression: &Expr) -> bool {
        use ty_python_semantic::types::{Type, TypeDefinition};
        self.hint_reads.set(self.hint_reads.get() + 1);
        let model = SemanticModel::new(&self.db, self.db.program_file(self.files[module]));
        let Some(ty @ Type::NominalInstance(_)) = expression.inferred_type(&model) else {
            return false;
        };
        let Some(TypeDefinition::StaticClass(class)) =
            ty.definition(&self.db, &model.program_environment())
        else {
            return false;
        };
        class.name(&self.db).as_deref() == Some("Pattern")
            && class.file(&self.db).path(&self.db).is_vendored_path()
            && model
                .resolve_module(Some("re"), 0)
                .and_then(|module| module.file(&self.db))
                == Some(class.file(&self.db))
    }

    pub(crate) fn data_attribute(&self, module: usize, expression: &ruff_python_ast::Expr) -> bool {
        use ty_python_semantic::types::Type as Ty;
        self.hint_reads.set(self.hint_reads.get() + 1);
        let model = SemanticModel::new(&self.db, self.db.program_file(self.files[module]));
        matches!(
            expression.inferred_type(&model),
            Some(Ty::NominalInstance(_) | Ty::LiteralValue(_))
        )
    }

    pub(crate) fn missing_module_member(
        &self,
        module: usize,
        expression: &Expr,
        attribute: &ruff_python_ast::ExprAttribute,
    ) -> bool {
        use ty_python_semantic::types::{
            Type as Ty, ide_support::static_member_type_for_attribute,
        };
        let model = SemanticModel::new(&self.db, self.db.program_file(self.files[module]));
        matches!(
            attribute.value.inferred_type(&model),
            Some(Ty::ModuleLiteral(_))
        ) && expression
            .inferred_type(&model)
            .is_some_and(|value| value.is_unknown())
            && static_member_type_for_attribute(&model, attribute).is_none()
    }

    /// A missing descriptor on an exact builtin literal raises at the Python lookup site.
    pub(crate) fn missing_literal_attribute(
        &self,
        module: usize,
        attribute: &ruff_python_ast::ExprAttribute,
    ) -> bool {
        use ty_python_semantic::types::{
            Type as Ty, ide_support::static_member_type_for_attribute,
        };
        // Some protocol slots have no declaration in typeshed, even on exact builtins.
        if ruff_python_ast::helpers::is_dunder(attribute.attr.as_str()) {
            return false;
        }
        self.hint_reads.set(self.hint_reads.get() + 1);
        let model = SemanticModel::new(&self.db, self.db.program_file(self.files[module]));
        matches!(attribute.value.inferred_type(&model), Some(Ty::LiteralValue(value)) if !value.is_enum())
            && static_member_type_for_attribute(&model, attribute).is_none()
    }

    pub(crate) fn is_special_form(
        &self,
        module: usize,
        expression: &Expr,
        form: ty_python_semantic::types::SpecialFormType,
    ) -> bool {
        use ty_python_semantic::types::Type as Ty;
        self.hint_reads.set(self.hint_reads.get() + 1);
        let model = SemanticModel::new(&self.db, self.db.program_file(self.files[module]));
        matches!(
            expression.inferred_type(&model),
            Some(Ty::SpecialForm(found)) if found == form
        )
    }

    /// Whether ty reads this module-level value as a type rather than as an operation
    /// on values: a union of types written `X | Y`, `Union[...]` or `Optional[...]`,
    /// a parameterized class, a `Callable[...]` or a `Literal[...]`.
    pub(crate) fn is_type_form_value(&self, module: usize, value: &Expr) -> bool {
        use ty_python_semantic::types::{KnownInstanceType as Known, Type as Ty};
        self.hint_reads.set(self.hint_reads.get() + 1);
        let model = SemanticModel::new(&self.db, self.db.program_file(self.files[module]));
        matches!(
            value.inferred_type(&model),
            Some(
                Ty::GenericAlias(_)
                    | Ty::KnownInstance(
                        Known::UnionType(_)
                            | Known::Literal(_)
                            | Known::Annotated(_)
                            | Known::TypeGenericAlias(_)
                            | Known::Callable(_)
                    )
            )
        )
    }

    /// Resolve an indexed class reference using the annotation's declaring scope.
    pub(crate) fn annotation_class(
        &self,
        module: usize,
        annotation: &Expr,
    ) -> Option<AnnotationClass> {
        use ruff_python_ast::HasNodeIndex;
        use ty_python_semantic::types::{Type, TypeDefinition};

        // Recursively parsed string contents have no node in the indexed module.
        annotation.node_index().load().as_u32()?;
        let spelling = match annotation {
            Expr::StringLiteral(s)
                if ruff_python_stdlib::identifiers::is_identifier(s.value.to_str()) =>
            {
                Some(s.value.to_str())
            }
            Expr::Name(n) if !self.declarations.is_empty() => Some(n.id.as_str()),
            Expr::Attribute(_) if !self.declarations.is_empty() => None,
            _ => return None,
        };
        let spelled_layout = spelling.and_then(crate::frontend::builtin_annotation);
        let unplaced = || spelled_layout.map(|_| AnnotationClass::Builtin(None));
        self.hint_reads.set(self.hint_reads.get() + 1);
        let model = SemanticModel::new(&self.db, self.db.program_file(self.files[module]));
        let ty = annotation_type(&self.db, &model, annotation)?;
        let env = model.program_environment();
        if ty.is_none(&self.db) {
            return Some(AnnotationClass::Builtin(Some(crate::ir::Type::None)));
        }
        let class_type = if matches!(ty, Type::NominalInstance(_)) {
            ty
        } else if let Some(binding) = self.reaching_binding(module, annotation) {
            // A float annotation is widened in type position. The imported class object
            // still distinguishes the builtin from an explicit union with the same members.
            let ty_python_core::definition::DefinitionKind::ImportFrom(import) =
                binding.kind(&self.db)
            else {
                return unplaced();
            };
            let imported = import
                .alias(&self.parsed(self.files[module]))
                .inferred_type(&model)?;
            if !imported.is_class_literal() {
                return unplaced();
            }
            imported
        } else if spelled_layout == Some(crate::ir::Type::Float)
            && concrete_scalar(&self.db, &env, ty)
        {
            return None;
        } else {
            return unplaced();
        };
        let class @ TypeDefinition::StaticClass(definition) =
            class_type.definition(&self.db, &env)?
        else {
            return unplaced();
        };
        if self.is_vendored_module_file(&model, definition.file(&self.db), "builtins") {
            return Some(AnnotationClass::Builtin(
                crate::frontend::builtin_annotation(&definition.name(&self.db)?),
            ));
        }
        let location = class.focus_range(&self.db)?;
        let file = location.file();
        if let Some(owner) = self.files.iter().position(|f| *f == file) {
            return Some(AnnotationClass::Linked(owner, location.range()));
        }
        if !self.declarations.contains(&file) || self.parsed(file).has_syntax_errors() {
            return unplaced();
        }
        let path = file.path(&self.db).as_system_path()?;
        let source = ruff_db::source::source_text(&self.db, file);
        let position = ruff_db::source::line_index(&self.db, file)
            .line_column(location.range().start(), source.as_str());
        Some(AnnotationClass::Declaration {
            location: format!("{path}:{}:{}", position.line, position.column),
            source: (path.extension() == Some("py")
                && self.class_methods_have_linked_execution(definition, path.as_std_path()))
            .then_some(location),
        })
    }

    /// Match the guarded return to its executable providers before checking the selected body.
    fn check_selected_class_return<'a>(
        &self,
        graph: &crate::modules::SourceGraph,
        owner: crate::modules::DefinitionId,
        class: ruff_db::files::FileRange,
        winners: impl Iterator<Item = (usize, crate::dynamic::RegisteredSource<'a>)> + Clone,
    ) -> Option<Result<(), String>> {
        let physical = |path: &Path, source: &str| {
            winners.clone().find_map(|(id, winner)| {
                (crate::modules::same_source_path(winner.path, path) && winner.source == source)
                    .then_some(id)
            })
        };
        let module = &graph.modules[owner.module];
        let function_module = physical(&module.path, module.original_source())?;
        let db = &graph.session.db;
        let class_module = physical(
            class.file().path(db).as_system_path()?.as_std_path(),
            ruff_db::source::source_text(db, class.file()).as_str(),
        )?;
        let file = self.files[function_module];
        let parsed = self.parsed(file);
        // The graph's index addresses its folded body; this session parses the source.
        let site = graph.modules[owner.module].parsed.suite().get(owner.statement)?.range();
        let function = parsed
            .suite()
            .iter()
            .find(|statement| statement.range() == site)?
            .as_function_def_stmt()?;
        if !matches!(
            self.annotation_class(function_module, function.returns.as_deref()?),
            Some(AnnotationClass::Linked(module, range)) if module == class_module && range == class.range()
        ) {
            return None;
        }
        let diagnostics = self.db.check_file(file);
        let error = diagnostics.iter().find(|diagnostic| {
            diagnostic.severity() >= Severity::Error
                && primary_range(diagnostic, file)
                    .is_some_and(|range| function.range().contains_range(range))
        });
        Some(error.map_or(Ok(()), |error| {
            Err(error
                .display(&self.db, &DisplayDiagnosticConfig::new("imre"))
                .to_string())
        }))
    }

    /// Resolve a bare `object` base at the point where the class is defined.
    pub(crate) fn builtin_object_base(&self, module: usize, base: &Expr) -> bool {
        base.as_name_expr().is_some_and(|name| name.id == "object")
            && self.is_known_class(module, base, ty_python_semantic::types::KnownClass::Object)
    }

    /// The native list and tuple storage belongs to the exact builtins, even through an alias.
    pub(crate) fn is_builtin_sequence_class(&self, module: usize, expression: &Expr) -> bool {
        use ty_python_semantic::types::{KnownClass, ProgramEnvironment, Type as Ty};
        self.hint_reads.set(self.hint_reads.get() + 1);
        let file = self.db.program_file(self.files[module]);
        let model = SemanticModel::new(&self.db, file);
        let Some(ty @ Ty::ClassLiteral(_)) = expression.inferred_type(&model) else {
            return false;
        };
        let env = ProgramEnvironment::from_file(file);
        ty.definition(&self.db, &env).is_some_and(|definition| {
            [KnownClass::List, KnownClass::Tuple]
                .into_iter()
                .any(|class| {
                    class
                        .to_subclass_of(&self.db, &env)
                        .definition(&self.db, &env)
                        .as_ref()
                        == Some(&definition)
                })
        })
    }

    /// Verify that this eager name reads the class declaration selected by the source graph.
    pub(crate) fn captures_class(
        &self,
        module: usize,
        expression: &Expr,
        class: crate::modules::DefinitionId,
    ) -> bool {
        use ty_python_semantic::types::Type;
        if !expression.is_name_expr() || self.sole_binding(module, expression).is_none() {
            return false;
        }
        let model = SemanticModel::new(&self.db, self.db.program_file(self.files[module]));
        let Some(ty @ Type::ClassLiteral(_)) = expression.inferred_type(&model) else {
            return false;
        };
        self.is_class_declaration(&model, ty, class)
    }

    fn is_class_declaration<'db>(
        &'db self,
        model: &SemanticModel<'db>,
        ty: ty_python_semantic::types::Type<'db>,
        class: crate::modules::DefinitionId,
    ) -> bool {
        use ty_python_semantic::types::TypeDefinition;
        matches!(ty.definition(&self.db, &model.program_environment()),
            Some(definition @ TypeDefinition::StaticClass(_))
                if definition.focus_range(&self.db) == Some(self.class_declaration(class)))
    }

    /// A constructor binding can also denote a factory. An instance test needs the class object.
    pub(crate) fn is_class_object(&self, module: usize, expr: &Expr) -> bool {
        self.hint_reads.set(self.hint_reads.get() + 1);
        let model = SemanticModel::new(&self.db, self.db.program_file(self.files[module]));
        expr.inferred_type(&model)
            .is_some_and(|ty| ty.is_class_literal())
    }

    /// Check the class definition at the use site, including aliases and local shadowing.
    pub(crate) fn is_stdlib_class(
        &self,
        module: usize,
        expr: &Expr,
        owner: &str,
        name: &str,
    ) -> bool {
        use ty_python_semantic::types::{Type, TypeDefinition};
        self.hint_reads.set(self.hint_reads.get() + 1);
        let model = SemanticModel::new(&self.db, self.db.program_file(self.files[module]));
        let Some(ty @ Type::ClassLiteral(_)) = expr.inferred_type(&model) else {
            return false;
        };
        matches!(ty.definition(&self.db, &model.program_environment()),
            Some(TypeDefinition::StaticClass(class))
                if class.name(&self.db).as_deref() == Some(name)
                    && self.is_vendored_module_file(&model, class.file(&self.db), owner))
    }

    fn is_vendored_module_file(&self, model: &SemanticModel<'_>, file: File, owner: &str) -> bool {
        file.path(&self.db).is_vendored_path()
            && model
                .resolve_module(Some(owner), 0)
                .and_then(|m| m.file(&self.db))
                == Some(file)
    }

    /// Resolve a storage-owning base at the class header, including imported aliases.
    pub(crate) fn is_collections_storage_base(&self, module: usize, base: &Expr) -> bool {
        use ty_python_semantic::types::{KnownClass, ProgramEnvironment, Type as Ty};
        self.hint_reads.set(self.hint_reads.get() + 1);
        let file = self.db.program_file(self.files[module]);
        let model = SemanticModel::new(&self.db, file);
        let Some(owner @ Ty::ClassLiteral(_)) = base.inferred_type(&model) else {
            return false;
        };
        let env = ProgramEnvironment::from_file(file);
        owner.definition(&self.db, &env).is_some_and(|definition| {
            if let ty_python_semantic::types::TypeDefinition::StaticClass(class) = &definition
                && class.name(&self.db).is_some_and(|name| {
                    imre_ast::class_attributes::COLLECTION_STORAGE_BASES.contains(&name.as_str())
                })
                && self.is_vendored_module_file(&model, class.file(&self.db), "builtins")
            {
                return true;
            }
            [KnownClass::OrderedDict, KnownClass::Deque]
                .into_iter()
                .any(|class| {
                    let canonical = class.to_instance(&self.db, &env);
                    canonical.definition(&self.db, &env).as_ref() == Some(&definition)
                })
        })
    }

    /// Check the class object bound to a name or attribute at its point of use.
    pub(crate) fn is_known_class(
        &self,
        module: usize,
        expression: &Expr,
        class: ty_python_semantic::types::KnownClass,
    ) -> bool {
        use ty_python_semantic::types::{ProgramEnvironment, Type as Ty};
        self.hint_reads.set(self.hint_reads.get() + 1);
        let file = self.db.program_file(self.files[module]);
        let model = SemanticModel::new(&self.db, file);
        let Some(ty @ Ty::ClassLiteral(_)) = expression.inferred_type(&model) else {
            return false;
        };
        let env = ProgramEnvironment::from_file(file);
        // ty represents tuple instances by their element types. Its subclass view
        // exposes the builtin definition without constructing an unparameterized tuple.
        let canonical = match class {
            ty_python_semantic::types::KnownClass::Tuple => class.to_subclass_of(&self.db, &env),
            _ => class.to_instance(&self.db, &env),
        };
        ty.definition(&self.db, &env)
            .is_some_and(|definition| canonical.definition(&self.db, &env) == Some(definition))
    }

    /// Bound methods on these sealed native receiver layouts cannot dispatch to a
    /// first-party class. Source subclasses of those layouts are rejected by the
    /// fixed-class collector. Unknowns, unions, protocols and first-party
    /// receivers keep the ordinary conservative name-based roots.
    pub(crate) fn sealed_native_method(
        &self,
        module: usize,
        attr: &ruff_python_ast::ExprAttribute,
    ) -> bool {
        use ty_python_semantic::types::{ProgramEnvironment, Type as Ty};
        self.hint_reads.set(self.hint_reads.get() + 1);
        let program = self.db.program_file(self.files[module]);
        let model = SemanticModel::new(&self.db, program);
        if !matches!(attr.inferred_type(&model), Some(Ty::BoundMethod(_))) {
            return false;
        }
        let Some(receiver @ Ty::NominalInstance(_)) = attr.value.inferred_type(&model) else {
            return false;
        };
        let Some(class) = receiver.definition(&self.db, &ProgramEnvironment::from_file(program))
        else {
            return false;
        };
        let Some(range) = class.focus_range(&self.db) else {
            return false;
        };
        let Some(path) = range.file().path(&self.db).as_vendored_path() else {
            return false;
        };
        // Use the bundled stdlib source identity, never a user-controlled module name.
        let module = match path.file_name() {
            Some("__init__.pyi") => path.parent().and_then(|parent| parent.file_name()),
            _ if path.extension() == Some("pyi") => path.file_stem(),
            _ => None,
        };
        matches!(
            module,
            Some("zipfile" | "io" | "_io" | "pathlib" | "re" | "gzip" | "hashlib" | "_hashlib")
        )
    }

    /// An unknown inferred type can also come from an invalid operation. Only a dynamic
    /// parameter that still supplies this name proves the checked frame's late-bound operand.
    pub(crate) fn is_dynamic_receiver(&self, module: usize, expression: &Expr) -> bool {
        use ty_python_core::definition::DefinitionKind;
        use ty_python_semantic::types::ide_support::{
            ImportAliasResolution, ResolvedDefinition, definitions_for_name,
        };
        use ty_python_semantic::types::{DynamicType, Type as Ty};

        let Some(name) = expression.as_name_expr() else {
            return false;
        };
        self.hint_reads.set(self.hint_reads.get() + 1);
        let file = self.db.program_file(self.files[module]);
        if ty_python_core::semantic_index(&self.db, file)
            .try_expression_scope_id(expression)
            .is_none()
        {
            return false;
        }
        let model = SemanticModel::new(&self.db, file);
        if !matches!(
            expression.inferred_type(&model),
            Some(Ty::Dynamic(DynamicType::Any | DynamicType::Unknown))
        ) {
            return false;
        }
        let definitions = definitions_for_name(
            &model,
            name.id.as_str(),
            name.into(),
            ImportAliasResolution::PreserveAliases,
        );
        matches!(
            definitions.as_slice(),
            [ResolvedDefinition::Definition(definition)]
                if matches!(definition.kind(&self.db), DefinitionKind::Parameter(_))
        )
    }

    /// A nominal instance here, instead of its declared optional union, records
    /// a source-level narrowing. The backend must still guard mutable rereads.
    pub(crate) fn narrowed_instance(&self, module: usize, expression: &Expr) -> bool {
        use ty_python_semantic::types::{KnownClass, ProgramEnvironment, Type as Ty};
        self.hint_reads.set(self.hint_reads.get() + 1);
        let program = self.db.program_file(self.files[module]);
        let model = SemanticModel::new(&self.db, program);
        let Some(ty @ Ty::NominalInstance(_)) = expression.inferred_type(&model) else {
            return false;
        };
        ty != KnownClass::NoneType.to_instance(&self.db, &ProgramEnvironment::from_file(program))
    }

    fn inferred_layout_type(
        &self,
        module: usize,
        value: &Expr,
    ) -> Option<ty_python_semantic::types::Type<'_>> {
        if matches!(
            value,
            Expr::Tuple(_) | Expr::List(_) | Expr::Set(_) | Expr::Dict(_)
        ) {
            return None;
        }
        self.inferred_operand_type(self.db.program_file(self.files[module]), value)
    }

    fn inferred_operand_type<'db>(
        &'db self,
        file: ProgramFile<'db>,
        value: &Expr,
    ) -> Option<ty_python_semantic::types::Type<'db>> {
        self.hint_reads.set(self.hint_reads.get() + 1);
        // Inferring one expression visits its scope. An unrelated loop can grow a
        // nested tuple type at every iteration, even for a simple scalar operand.
        let previous = READING_LAYOUT_HINT.replace(true);
        let inferred = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            value.inferred_type(&SemanticModel::new(&self.db, file))
        }));
        READING_LAYOUT_HINT.set(previous);
        match inferred {
            Ok(ty) => ty,
            Err(payload) if payload.is::<LayoutHintLimit>() => None,
            Err(payload) => std::panic::resume_unwind(payload),
        }
    }

    pub(crate) fn operand_types(&self, module: usize) -> OperandTypes<'_> {
        OperandTypes {
            program_stores: false,
            session: self,
            module,
        }
    }

    /// Get a scalar layout hint for an operand in its own lexical scope.
    pub(crate) fn scalar_type(&self, module: usize, value: &Expr) -> Option<crate::ir::Type> {
        self.inferred_scalar_layout(module, value, ScalarMatch::Assignable)
    }

    fn inferred_scalar_layout(
        &self,
        module: usize,
        value: &Expr,
        rule: ScalarMatch,
    ) -> Option<crate::ir::Type> {
        use ty_python_semantic::types::{ProgramEnvironment, Type as Ty};
        let mut ty = self.inferred_layout_type(module, value)?;
        // A test narrows a scalar to an intersection such as `str & ~AlwaysFalsy`.
        // Every value of it is a value of its one positive type and is stored as one.
        if let Ty::Intersection(bounds) = ty {
            let mut positive = bounds.iter_positive(&self.db);
            if let (Some(only), None) = (positive.next(), positive.next()) {
                ty = only;
            }
        }
        let env = ProgramEnvironment::from_file(self.db.program_file(self.files[module]));
        Self::scalar_layout(&self.db, &env, ty, rule)
    }

    fn scalar_layout<'db>(
        db: &'db dyn Db,
        env: &ty_python_semantic::types::ProgramEnvironment<'db>,
        ty: ty_python_semantic::types::Type<'db>,
        rule: ScalarMatch,
    ) -> Option<crate::ir::Type> {
        use crate::ir::Type;
        use ty_python_semantic::types::{KnownClass, Type as Ty};

        if matches!(rule, ScalarMatch::Exact) && ty.is_none(db) {
            return Some(Type::None);
        }
        if !matches!(
            ty,
            Ty::LiteralValue(_) | Ty::NominalInstance(_) | Ty::Union(_)
        ) {
            return None;
        }
        // ty expands a float annotation to float | int. Match that annotation
        // after the narrower bool and int cases; Imre checks the exact operand.
        [
            (KnownClass::Bool, Type::Bool),
            (KnownClass::Int, Type::Int),
            (KnownClass::Float, Type::Float),
            (KnownClass::Str, Type::Str),
            (KnownClass::Bytes, Type::Bytes),
        ]
        .into_iter()
        .find(|(class, _)| {
            let instance = class.to_instance(db, env);
            let accepted = if matches!(class, KnownClass::Float) {
                ty_python_semantic::types::UnionType::from_two_elements(
                    db,
                    env,
                    KnownClass::Int.to_instance(db, env),
                    instance,
                )
            } else {
                instance
            };
            match rule {
                ScalarMatch::Exact => ty == instance || ty == accepted,
                ScalarMatch::Assignable => ty.is_assignable_to(db, env, accepted),
            }
        })
        .map(|(_, ty)| ty)
    }

    /// A fixed field needs every possible result to fit its storage. Adding a proven
    /// string subtype to `str` leaves `str`, including a truth-narrowed intersection.
    pub(crate) fn has_string_layout(&self, module: usize, value: &Expr) -> bool {
        use ty_python_semantic::types::{KnownClass, ProgramEnvironment, Type as Ty, UnionType};
        let Some(ty) = self.inferred_layout_type(module, value) else {
            return false;
        };
        if matches!(ty, Ty::Never | Ty::Divergent(_)) {
            return false;
        }
        let env = ProgramEnvironment::from_file(self.db.program_file(self.files[module]));
        let text = KnownClass::Str.to_instance(&self.db, &env);
        ty == text || UnionType::from_two_elements(&self.db, &env, ty, text) == text
    }

    /// Recognize the canonical tuple[str, ...] type across calls, attributes and names.
    pub(crate) fn is_string_tuple(&self, module: usize, value: &Expr) -> bool {
        use ty_python_semantic::types::{KnownClass, ProgramEnvironment, Type as Ty};
        self.hint_reads.set(self.hint_reads.get() + 1);
        let file = self.db.program_file(self.files[module]);
        let env = ProgramEnvironment::from_file(file);
        let model = SemanticModel::new(&self.db, file);
        let text = KnownClass::Str.to_instance(&self.db, &env);
        value.inferred_type(&model) == Some(Ty::homogeneous_tuple(&self.db, &env, text))
    }

    /// Compare an argv expression to the canonical built-in list[str] instance,
    /// as declared for sys.argv in ty's vendored standard library. Equality
    /// (not assignability) rules out Any and lists with a different field ABI.
    pub(crate) fn is_string_list(&self, module: usize, value: &Expr) -> bool {
        self.hint_reads.set(self.hint_reads.get() + 1);
        let model = SemanticModel::new(&self.db, self.db.program_file(self.files[module]));
        let Some(actual) = value.inferred_type(&model) else {
            return false;
        };
        let Ok(sys) = ruff_db::files::vendored_path_to_file(&self.db, "stdlib/sys/__init__.pyi")
        else {
            return false;
        };
        let sys_model = SemanticModel::new(&self.db, self.db.program_file(sys));
        self.parsed(sys).syntax().body.iter().any(|stmt| {
            matches!(stmt, Stmt::AnnAssign(a) if a.target.as_name_expr().is_some_and(|name| name.id == "argv") && a.target.inferred_type(&sys_model) == Some(actual))
        })
    }

    /// A checked union can bind a single Python argument even when its members have
    /// no shared fixed layout.
    pub(crate) fn has_union_parameter(
        &self,
        module: usize,
        parameter: &ruff_python_ast::ParameterWithDefault,
    ) -> bool {
        use ruff_python_ast::HasNodeIndex;
        use ty_python_semantic::types::Type;

        if parameter.parameter.node_index().load().as_u32().is_none() {
            return false;
        }
        let model = SemanticModel::new(&self.db, self.db.program_file(self.files[module]));
        matches!(parameter.inferred_type(&model), Some(Type::Union(_)))
    }

    pub(crate) fn bottom_return_annotation(&self, module: usize, value: &Expr) -> bool {
        use ruff_python_ast::HasNodeIndex;

        if value.node_index().load().as_u32().is_none() {
            return false;
        }
        let model = SemanticModel::new(&self.db, self.db.program_file(self.files[module]));
        matches!(
            annotation_type(&self.db, &model, value),
            Some(ty_python_semantic::types::Type::Never)
        )
    }

    pub(crate) fn is_never(&self, module: usize, value: &ruff_python_ast::Expr) -> bool {
        self.hint_reads.set(self.hint_reads.get() + 1);
        let model = SemanticModel::new(&self.db, self.db.program_file(self.files[module]));
        matches!(
            value.inferred_type(&model),
            Some(ty_python_semantic::types::Type::Never)
        )
    }

    /// Extra object-call diagnostics use selected semantic files and the
    /// surviving source slots' diagnostic masks.
    fn check_fallback_contracts(
        &self,
        skipped: Option<&[Vec<TextRange>]>,
        overloads: &[Vec<CheckedDiagnostic>],
        calls: FallbackCalls,
        roots: impl Iterator<Item = (usize, usize)>,
        originals: Option<OriginalFiles<'_>>,
        checked_modules: Option<&[crate::modules::SourceModule]>,
    ) -> Result<(), String> {
        let mut errors = Vec::new();
        for (selected, id) in roots {
            let checks = match calls {
                FallbackCalls::All => FileChecks::FallbackCalls,
                FallbackCalls::DecoratorFactories => FileChecks::DecoratorFactories,
                FallbackCalls::FunctionBodies => FileChecks::FunctionBodyCalls,
                FallbackCalls::Entry(entry) if id == entry => FileChecks::FallbackCalls,
                _ => FileChecks::NamedFunctionCalls,
            };
            let module = checked_modules.map(|modules| &modules[id]);
            let check = |checks| {
                file_errors(
                    &self.db,
                    CheckedFile::new(
                        &self.db,
                        self.files[selected],
                        skipped.map_or(&[][..], |ranges| ranges[id].as_slice()),
                        overloads.get(id).map_or(&[][..], Vec::as_slice),
                        checks,
                        module.is_some_and(|m| !m.bundled),
                        self.explicit_check,
                        None,
                        originals,
                        &[][..],
                    ),
                )
            };
            errors.extend(check(checks).iter().map(|error| error.rendered.as_str()));
            // A deferred import owns calls inside its try statement.
            if checks == FileChecks::NamedFunctionCalls
                && let Some(module) = module.filter(|m| !m.optional_imports.is_empty())
                && errors.is_empty()
            {
                for error in check(FileChecks::FallbackCalls) {
                    if CALL_ARGUMENT_RULES.contains(&error.rule.as_str())
                        && error.range.is_some_and(|range| {
                            module
                                .optional_imports
                                .keys()
                                .any(|guard| guard.contains_range(range))
                        })
                    {
                        errors.push(error.rendered.as_str());
                    }
                }
            }
        }
        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors.join("\n"))
        }
    }

    #[cfg(test)]
    fn check_scopes(
        &mut self,
        skipped: Option<&[Vec<TextRange>]>,
        overloads: &[Vec<CheckedDiagnostic>],
    ) -> Result<(), String> {
        self.set_fixed_rules();
        self.fixed_errors(0..self.files.len(), skipped, overloads)
    }

    fn set_fixed_rules(&mut self) {
        DiagnosticRules::get(&self.db)
            .set_rules(&mut self.db)
            .to(self.rules.clone());
    }

    /// Borrow the rule-enabled owner of the current source revision.
    pub(crate) fn closed_program_session<'a>(
        &'a mut self,
        cache: Option<&'a mut AnalysisCache>,
        inputs: &crate::SourceInputs,
    ) -> Result<&'a Self, String> {
        let Some(cache) = cache else {
            self.set_closed_program_rules();
            return Ok(self);
        };
        if let Some(prior) = &mut cache.closed_diagnostics
            && prior.same_files(self, inputs)
        {
            prior.update(self, inputs)?;
        } else {
            // Layouts may retain a quiet handle to the lowering database.
            let mut session = self.diagnostic_copy()?;
            session.set_closed_program_rules();
            cache.closed_diagnostics = Some(CachedSession::new(session, inputs));
        }
        Ok(&cache.closed_diagnostics.as_ref().unwrap().session)
    }

    pub(crate) fn guarded_signature_error(
        &self,
        module: usize,
        function: TextRange,
    ) -> Option<String> {
        let file = self.files[module];
        self.db.check_file(file).into_iter().find_map(|error| {
            let range = error.primary_span()?.range()?;
            (is_legacy_rule(error.id().as_str(), "unresolved-import")
                && range.end() <= function.start()
                && signature_uses_guarded_import(&self.db, file, range, |r| r == function))
            .then(|| {
                error
                    .display(&self.db, &DisplayDiagnosticConfig::new("imre"))
                    .to_string()
            })
        })
    }

    pub(crate) fn set_closed_program_rules(&mut self) {
        // The source checker and supplemental fallback diagnostics filter the
        // same ty results without changing rules or invalidating inference.
        let mut rules = RuleSelection::default();
        for name in [
            "invalid-return-type",
            "empty-body",
            "invalid-parameter-default",
            "invalid-assignment",
            "unresolved-import",
            "call-non-callable",
        ]
        .into_iter()
        .chain(CALL_ARGUMENT_RULES.iter().copied())
        {
            for lint in rule_family(default_lint_registry(), name) {
                rules.enable(lint, Severity::Error, ty_python_semantic::lint::LintSource::Default);
            }
        }
        DiagnosticRules::get(&self.db)
            .set_rules(&mut self.db)
            .to(Arc::new(rules));
    }

    /// ty omits diagnostics in unreachable statements. A direct call can still
    /// name a single declared function there, even when its callee type is Never.
    fn dormant_call_errors(
        &self,
        file: File,
        path: &Path,
        declarations: DeclaredSignatures<'_>,
        errors: &mut Vec<(TextSize, String)>,
    ) {
        use ty_python_semantic::types::ide_support::unreachable_ranges;
        let db = &self.db;
        let source = db.program_file(file);
        let ranges = unreachable_ranges(db, source);
        if ranges.is_empty() {
            return;
        }
        let parsed = self.parsed(file);
        let model = SemanticModel::new(db, source);
        let mut check = |call: &ruff_python_ast::ExprCall| -> Option<()> {
            let name = call.func.as_name_expr()?;
            if !ranges.iter().any(|r| r.range.contains_range(call.range()))
                || call.func.inferred_type(&model)? != ty_python_semantic::types::Type::Never
            {
                return None;
            }
            let definition =
                resolved_name_definition(&model, name, ImportAliasResolution::ResolveAliases)?;
            let ty_python_core::definition::DefinitionKind::Function(function) =
                definition.kind(db)
            else {
                return None;
            };
            let owner = definition.file(db);
            let body = self.parsed(owner);
            let function = function.node(&body);
            // Decorators can replace the callable and its Python binding convention.
            if !function.decorator_list.is_empty() || function.type_params.is_some() {
                return None;
            }
            let owner_model = SemanticModel::new(db, db.program_file(owner));
            for (index, declared) in function.parameters.iter_non_variadic_params().enumerate() {
                let param = &declared.parameter;
                if declarations
                    .parameters(db)
                    .contains(&(owner, declared.range()))
                    && let Some(value) = crate::frontend::known_declared_argument(
                        &call.arguments,
                        &function.parameters,
                        index,
                        param.name.as_str(),
                    )
                    && let Some(expected) = param.inferred_type(&owner_model)
                    && let Some(actual) = value.inferred_type(&model)
                    && let Some(error) =
                        Self::scalar_contract_error(&model, expected, value, actual, || false)
                {
                    errors.push((value.start(), error.with_path(path).to_string()));
                }
            }
            Some(())
        };
        let mut body: &[Stmt] = parsed.suite();
        for dead in ranges {
            body = &body[body.partition_point(|stmt| stmt.end() <= dead.range.start())..];
            let (affected, remaining) =
                body.split_at(body.partition_point(|stmt| stmt.start() < dead.range.end()));
            ruff_python_ast::helpers::any_over_body(affected, |expr| {
                if let Expr::Call(call) = expr {
                    check(call);
                }
                false
            });
            body = remaining;
        }
    }

    /// Project physical source slots into the explicit file roles and diagnostic masks.
    /// Keep slot order and duplicates: original diagnostic matching uses the first owner.
    pub(crate) fn closed_file_roots<'a>(
        &self,
        modules: &'a [impl ClosedSource],
        skipped: Option<&'a [Vec<TextRange>]>,
        overloads: &'a [Vec<CheckedDiagnostic>],
        checked_bodies: Option<&crate::modules::RegisteredSourceErrors>,
    ) -> Vec<ClosedFileRoot<'a>> {
        assert_eq!(modules.len(), self.files.len());
        modules
            .iter()
            .zip(&self.files)
            .enumerate()
            .map(|(id, (module, &file))| {
                let project = module.project_path();
                let diagnostic_path =
                    project.filter(|path| path.extension().is_none_or(|ext| ext != "pyi"));
                ClosedFileRoot {
                    file,
                    role: ClosedFileRole {
                        supplies_declarations: module.supplies_declarations(),
                        first_party: project.is_some(),
                        program: diagnostic_path.is_some(),
                    },
                    diagnostic_path,
                    original: module.checked_source(id),
                    skipped: skipped.map_or(&[], |ranges| ranges[id].as_slice()),
                    overloads: overloads.get(id).map_or(&[], Vec::as_slice),
                    body_checked: checked_bodies
                        .and_then(|bodies| bodies.get(&id))
                        .is_some_and(Vec::is_empty),
                }
            })
            .collect()
    }

    pub(crate) fn closed_program_errors(
        &self,
        roots: &[ClosedFileRoot<'_>],
        native: Option<&crate::frontend::phase::Diagnostic>,
    ) -> Result<(), String> {
        use ty_python_core::definition::DefinitionKind;

        if !roots.iter().any(|root| root.role.first_party) {
            return Ok(());
        }
        let mut defaults = HashMap::<File, Vec<_>>::new();
        let mut written_return = None;
        let mut call_shapes = Vec::new();
        let mut program_files = Vec::new();
        let mut parameters = Vec::new();
        let mut result_scopes: HashMap<File, Vec<FileScopeId>> = HashMap::new();
        let mut class_files = Vec::new();
        for root in roots {
            let file = root.file;
            if root.role.program {
                program_files.push(file);
            }
            if !root.role.supplies_declarations {
                continue;
            }
            let source = self.db.program_file(file);
            let index = ty_python_core::semantic_index(&self.db, source);
            let parsed = ruff_db::parsed::parsed_module(&self.db, source.python_file(&self.db))
                .load(&self.db);
            let excluded = std::cell::LazyCell::new(|| {
                ty_python_semantic::types::ide_support::unreachable_ranges(&self.db, source)
            });
            for scope in index.scope_ids() {
                use ty_python_core::scope::NodeWithScopeKind;
                let owner = scope.node(&self.db);
                if matches!(owner, NodeWithScopeKind::Class(_)) && class_files.last() != Some(&file)
                {
                    class_files.push(file);
                }
                if let NodeWithScopeKind::Function(function) = owner {
                    let function = function.node(&parsed);
                    // A generator's annotation describes the iterator, including a separate
                    // completion value. Leave that contract with the generator checker.
                    if root.role.first_party
                        && let Some(annotation) = function.returns.as_deref()
                        && !scope.file_scope_id(&self.db).is_generator_function(index)
                    {
                        let scope = scope.file_scope_id(&self.db);
                        result_scopes.entry(file).or_default().push(scope);
                        if written_return.is_none()
                            && let Some((module, path)) = root.original
                            && path.extension().is_none_or(|ext| ext != "pyi")
                            && let Some((operand, report)) = native
                                .and_then(|r| r.declared_return(module, path, annotation.range()))
                            && !root.skipped.iter().any(|r| r.contains_range(operand))
                            && !index.is_in_type_checking_block(scope, operand)
                            && dormant_operand(&self.db, index, scope, operand, || {
                                excluded.iter().any(|r| r.range.contains_range(operand))
                            })
                        {
                            written_return = Some(report);
                        }
                    }
                    let parameter_start = parameters.len();
                    for parameter in function.parameters.iter() {
                        let Some(annotation) = parameter.annotation() else {
                            continue;
                        };
                        parameters.push((file, parameter.range()));
                        // A default is a declaration-time value even if no call
                        // ever supplies the parameter. ty accepts scalar subtypes.
                        let Some((path, value)) = root.diagnostic_path.zip(parameter.default())
                        else {
                            continue;
                        };
                        let model = SemanticModel::new(&self.db, source);
                        if !root.skipped.iter().any(|r| r.contains_range(value.range()))
                            && let Some(expected) = annotation_type(&self.db, &model, annotation)
                            && let Some(actual) = value.inferred_type(&model)
                            && actual.is_assignable_to(
                                &self.db,
                                &model.program_environment(),
                                expected,
                            )
                            && !Self::written_scalar_union_accepts(&model, annotation, actual)
                            && let Some(error) =
                                Self::scalar_contract_error(&model, expected, value, actual, || {
                                    true
                                })
                            && !index.is_in_type_checking_block(
                                scope.file_scope_id(&self.db),
                                function.range(),
                            )
                            && !excluded
                                .iter()
                                .any(|r| r.range.contains_range(value.range()))
                        {
                            defaults
                                .entry(file)
                                .or_default()
                                .push((value.start(), error.with_path(path).to_string()));
                        }
                    }
                    if root.role.program
                        && function.decorator_list.is_empty()
                        && function.type_params.is_none()
                        && (function.returns.is_some() || parameters.len() != parameter_start)
                        && let Some(definition) = index.try_definition(&self.db, function)
                    {
                        call_shapes.push(definition);
                    }
                }
            }
        }
        // Another file can write an explicitly declared module attribute even
        // when neither file contributes a function or class.
        let has_shared_contracts = !parameters.is_empty()
            || !result_scopes.is_empty()
            || !class_files.is_empty()
            || program_files.iter().any(|&file| {
                ty_python_core::semantic_index(&self.db, self.db.program_file(file))
                    .use_def_map(&self.db, FileScopeId::global())
                    .definitions_with_usage()
                    .any(|(_, def, _)| {
                        matches!(def.kind(&self.db), DefinitionKind::AnnotatedAssignment(_))
                    })
            });
        for scopes in result_scopes.values_mut() {
            scopes.sort_unstable();
        }
        call_shapes.sort_unstable();
        class_files.sort_unstable();
        let declarations = DeclaredSignatures::new(
            &self.db,
            parameters,
            class_files,
            call_shapes,
            program_files,
        );
        let originals = OriginalFiles::new(
            &self.db,
            roots
                .iter()
                .filter_map(|root| Some((root.original?.0, root.file)))
                .collect::<Vec<_>>(),
        );
        let project_files = roots
            .iter()
            .filter_map(|root| root.diagnostic_path.map(|path| (root, path)));
        let mut errors = Vec::new();
        for (root, path) in project_files.clone() {
            let file = root.file;
            if !has_shared_contracts {
                let index = ty_python_core::semantic_index(&self.db, self.db.program_file(file));
                if !index.scope_ids().any(|scope| {
                    index
                        .use_def_map(&self.db, scope.file_scope_id(&self.db))
                        .definitions_with_usage()
                        .any(|(_, def, _)| {
                            matches!(def.kind(&self.db), DefinitionKind::AnnotatedAssignment(_))
                        })
                }) {
                    continue;
                }
            }
            let mut dormant = defaults.remove(&file).unwrap_or_default();
            if !declarations.parameters(&self.db).is_empty() {
                self.dormant_call_errors(file, path, declarations, &mut dormant);
            }
            // The default body check covers ty's declaration rules on the same bindings.
            let checked = CheckedFile::new(
                &self.db,
                file,
                root.skipped,
                root.overloads,
                FileChecks::DeclaredSignatures,
                true,
                self.explicit_check,
                Some(declarations),
                Some(originals),
                result_scopes.get(&file).map_or(&[][..], Vec::as_slice),
            );
            let ty_errors = if root.body_checked {
                &[][..]
            } else {
                file_errors(&self.db, checked).as_slice()
            };
            let mut exact = Vec::new();
            let returns = result_scopes.get(&file).map_or(&[][..], Vec::as_slice);
            self.exact_operands(
                root,
                path,
                declarations.program_files(&self.db),
                returns,
                ty_errors,
                &mut exact,
            );
            // Merge source diagnostics in operand order, including cached ty-clean bodies.
            let mut dormant: Vec<_> = dormant
                .into_iter()
                .map(|(start, message)| (start, message, false))
                .chain(
                    exact
                        .into_iter()
                        .map(|(start, message)| (start, message, true)),
                )
                .collect();
            dormant.sort_by_key(|(start, _, _)| *start);
            let mut dormant = dormant.into_iter().peekable();
            for error in ty_errors {
                while let Some((_, message, _)) = dormant.next_if(|(start, _, exact_call)| {
                    error.range.is_none_or(|r| {
                        *start <= r.start()
                            || *exact_call
                                && CALL_ARGUMENT_RULES.contains(&error.rule.as_str())
                                && r.contains(*start)
                    })
                }) {
                    errors.push(message);
                }
                let original = native.and_then(|report| {
                    let (owner, _) = error.declaration?;
                    let declaration = roots.iter().find(|root| root.file == owner)?.original;
                    Self::matching_original_operand(error, declaration, root.original, report)
                });
                errors.push(original.map_or_else(|| error.rendered.clone(), ToString::to_string));
            }
            errors.extend(dormant.map(|(_, message, _)| message));
        }
        if !errors.is_empty() {
            return Err(errors.join("\n"));
        }
        for report in native.into_iter().flat_map(|native| native.reports()) {
            let selected = roots.iter().filter_map(|root| root.original);
            report.check_declared_operand(selected)?;
        }
        if let Some(report) = written_return {
            return Err(report.to_string());
        }
        for (root, _) in project_files {
            let file = root.file;
            if let Some(scopes) = result_scopes.get(&file)
                && let Some(error) =
                    dormant_returns(&self.db, file, scopes.clone(), root.skipped.to_vec())
            {
                return Err(error.clone());
            }
        }
        Ok(())
    }

    /// Preserve the original error only for the same operand and parameter declaration.
    fn matching_original_operand<'a>(
        error: &CheckedError,
        declaration: Option<(usize, &Path)>,
        operand: Option<(usize, &Path)>,
        report: &'a crate::frontend::phase::Diagnostic,
    ) -> Option<&'a crate::frontend::phase::Diagnostic> {
        let (_, annotation) = error.declaration?;
        let (declaration, _) = declaration?;
        let (_, path) = operand?;
        report.matching_declared_operand(path, error.range?, declaration, annotation)
    }

    fn fixed_errors(
        &self,
        roots: impl Iterator<Item = usize>,
        skipped: Option<&[Vec<TextRange>]>,
        overloads: &[Vec<CheckedDiagnostic>],
    ) -> Result<(), String> {
        let errors: Vec<_> = roots
            .flat_map(|index| {
                let file = self.files[index];
                let checked = CheckedFile::new(
                    &self.db,
                    file,
                    skipped.map_or(&[][..], |ranges| ranges[index].as_slice()),
                    overloads.get(index).map_or(&[][..], Vec::as_slice),
                    FileChecks::Full,
                    false,
                    self.explicit_check,
                    None,
                    None,
                    &[][..],
                );
                file_errors(&self.db, checked)
                    .iter()
                    .map(|error| error.rendered.as_str())
            })
            .collect();
        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors.join("\n"))
        }
    }
}

/// Reachable-only entry profiles can select different scopes of the same source.
#[salsa::interned]
struct CheckedFile<'db> {
    #[returns(copy)]
    file: File,
    skipped: Vec<TextRange>,
    overloads: Vec<CheckedDiagnostic>,
    #[returns(copy)]
    checks: FileChecks,
    #[returns(copy)]
    first_party: bool,
    #[returns(copy)]
    explicit_check: bool,
    #[returns(copy)]
    declarations: Option<DeclaredSignatures<'db>>,
    #[returns(copy)]
    originals: Option<OriginalFiles<'db>>,
    /// Explicit return diagnostics depend on the declared result scopes of this file.
    #[returns(ref)]
    result_scopes: Vec<FileScopeId>,
}

/// Signature facts used across files in the selected program.
#[salsa::interned]
struct DeclaredSignatures<'db> {
    parameters: Vec<(File, TextRange)>,
    class_files: Vec<File>,
    /// Undecorated first-party declarations with a parameter or result annotation.
    call_shapes: Vec<ty_python_core::definition::Definition<'db>>,
    #[returns(ref)]
    program_files: Vec<File>,
}

/// Files to which the native checker's declaration slots still refer.
#[salsa::interned]
struct OriginalFiles<'db> {
    #[returns(ref)]
    files: Vec<(usize, File)>,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
enum FileChecks {
    Full,
    DeclaredSignatures,
    FunctionBodyCalls,
    NamedFunctionCalls,
    FallbackCalls,
    DecoratorFactories,
}

#[derive(Clone, Copy)]
pub(crate) struct FallbackChecks {
    pub(crate) calls: FallbackCalls,
    pub(crate) checked_file: bool,
}

/// Files in which a checked object fallback also enforces call arguments.
#[derive(Clone, Copy, Default)]
pub(crate) enum FallbackCalls {
    #[default]
    None,
    /// Local annotated calls in function bodies when a Python script needs a boxed operation.
    FunctionBodies,
    /// Direct calls to annotated source functions while an import uses runtime classes.
    NamedFunctions,
    Entry(usize),
    All,
    /// A factory must return a callable to decorate the method.
    DecoratorFactories,
}

/// The earliest write to a module name through its namespace or a checked literal.
#[salsa::tracked]
fn first_global_item_write(
    db: &dyn LiteralSourceDb,
    file: File,
    key: String,
    bound: TextSize,
) -> Option<TextSize> {
    let source = db.program_file(file);
    let parsed = ruff_db::parsed::parsed_module(db, source.python_file(db)).load(db);
    let model = SemanticModel::new(db, source);
    let mut exec_write = None;
    for stmt in parsed.suite() {
        if let Some(assignment) = stmt.as_assign_stmt() {
            for item in assignment
                .targets
                .iter()
                .filter_map(Expr::as_subscript_expr)
            {
                let Some(literal) = item.slice.as_string_literal_expr() else {
                    continue;
                };
                let name = literal.value.to_str();
                if name != "exec" && (item.start() < bound || name != key) {
                    continue;
                }
                let Some(call) =
                    execution::assigned_value(db, file, &parsed, &item.value, Expr::is_name_expr)
                        .and_then(Expr::as_call_expr)
                else {
                    continue;
                };
                if call.arguments.is_empty()
                    && resolves_to_stdlib_function(&model, &call.func, "builtins", "globals")
                {
                    if name == key && item.start() >= bound {
                        return Some(item.start());
                    }
                    if name == "exec" {
                        exec_write = Some(item.start())
                    }
                }
            }
            continue;
        }
        let Some(call) = stmt
            .as_expr_stmt()
            .and_then(|stmt| stmt.value.as_call_expr())
        else {
            continue;
        };
        if !call
            .func
            .as_name_expr()
            .is_some_and(|name| name.id == "exec")
            || call.arguments.len() != 1
        {
            continue;
        }
        if exec_write.is_some_and(|at| {
            shipped_exports::binding_at_use(db, file, &call.func)
                .is_none_or(|binding| at >= binding.focus_range(db, &parsed).end())
        }) {
            continue;
        }
        let Some(literal) = execution::selected_module_exec_literal(&model, file, &parsed, call)
        else {
            continue;
        };
        let source = ruff_db::source::source_text(db, file);
        let Ok(text) = crate::frontend::exec_literal_text(literal, source.as_str()) else {
            continue;
        };
        let Some(site) = call.arguments.args.first().map(Ranged::start) else {
            continue;
        };
        let Ok((child, _, child_parsed)) = execution::checked_literal_source(db, file, site, text)
        else {
            continue;
        };
        let index = ty_python_core::semantic_index(db, db.program_file(child));
        let scope = FileScopeId::global();
        let binds = |name: &str| {
            let Some(symbol) = index.place_table(scope).symbol_id(name) else {
                return false;
            };
            index
                .use_def_map(db, scope)
                .end_of_scope_symbol_bindings(symbol)
                .any(|binding| {
                    let Some(definition) = binding.binding.definition() else {
                        return false;
                    };
                    let range = definition.kind(db).target_range(&child_parsed);
                    let body = child_parsed.suite();
                    body.get(body.partition_point(|stmt| stmt.end() <= range.start()))
                        .and_then(Stmt::as_assign_stmt)
                        .is_some_and(|assignment| {
                            assignment
                                .targets
                                .iter()
                                .any(|target| target.range() == range)
                        })
                })
        };
        if call.start() >= bound && binds(&key) {
            return Some(call.start());
        }
        if binds("exec") {
            exec_write = Some(call.start())
        }
    }
    None
}

/// Return the single global binding of a name read by a deferred function.
fn sole_global_name<'db>(
    model: &SemanticModel<'db>,
    name: &ruff_python_ast::ExprName,
) -> Option<ty_python_core::definition::Definition<'db>> {
    let index = ty_python_core::semantic_index(model.db(), model.program_file());
    let scope = FileScopeId::global();
    let symbol = index.place_table(scope).symbol_id(name.id.as_str())?;
    let mut definitions = index
        .use_def_map(model.db(), scope)
        .end_of_scope_symbol_bindings(symbol);
    let binding = definitions.next()?.binding.definition()?;
    definitions.next().is_none().then_some(binding)
}

/// A namespace store changes the call shape only while its binding is current.
fn changed_module_binding<'db>(
    db: &'db dyn LiteralSourceDb,
    model: &SemanticModel<'db>,
    value: &Expr,
    definition: ty_python_core::definition::Definition<'db>,
) -> bool {
    let caller = model.file();
    let index = ty_python_core::semantic_index(db, model.program_file());
    let scope = index.try_expression_scope_id(value);
    let written = |binding: ty_python_core::definition::Definition<'db>, key: String| {
        let file = binding.file(db);
        let parsed =
            ruff_db::parsed::parsed_module(db, db.program_file(file).python_file(db)).load(db);
        let bound = binding.focus_range(db, &parsed).end();
        first_global_item_write(db, file, key, bound).is_some_and(|site| {
            file != caller || site < value.start() || scope.is_some_and(|scope| !scope.is_global())
        })
    };
    if definition.file(db) != caller
        && definition.file_scope(db).is_global()
        && definition
            .name(db)
            .is_some_and(|key| written(definition, key))
    {
        return true;
    }
    let Some((scope, name)) = scope.zip(value.as_name_expr()) else {
        return false;
    };
    let Some(symbol) = index.place_table(scope).symbol_id(name.id.as_str()) else {
        return false;
    };
    index.symbol_resolves_to_global_scope(symbol, scope)
        && shipped_exports::binding_at_use(db, caller, value)
            .or_else(|| sole_global_name(model, name))
            .is_some_and(|binding| written(binding, name.id.to_string()))
}

/// Replacing the code or defaults of the selected function can change the
/// arguments Python accepts without changing the binding at the call.
#[salsa::tracked(returns(ref))]
fn function_layout_writes<'db>(
    db: &'db dyn Db,
    file: File,
) -> Vec<ty_python_core::definition::Definition<'db>> {
    use ty_python_core::definition::DefinitionKind;
    use ty_python_semantic::types::{Type, TypeDefinition};

    let source = db.program_file(file);
    let index = ty_python_core::semantic_index(db, source);
    let parsed = ruff_db::parsed::parsed_module(db, source.python_file(db)).load(db);
    let model = SemanticModel::new(db, source);
    let mut functions = Vec::new();
    for scope in index.scope_ids() {
        for (_, def, _) in index
            .use_def_map(db, scope.file_scope_id(db))
            .definitions_with_usage()
        {
            let DefinitionKind::Assignment(assignment) = def.kind(db) else {
                continue;
            };
            let Some(attr) = assignment.target(&parsed).as_attribute_expr() else {
                continue;
            };
            if matches!(
                attr.attr.as_str(),
                "__code__" | "__defaults__" | "__kwdefaults__"
            ) && let Some(ty @ Type::FunctionLiteral(_)) = attr.value.inferred_type(&model)
                && let Some(TypeDefinition::Function(function)) =
                    ty.definition(db, &model.program_environment())
            {
                functions.push(function);
            }
        }
    }
    functions
}

/// Follow an imported name only when it has one source definition.
fn resolved_name_definition<'db>(
    model: &SemanticModel<'db>,
    name: &ruff_python_ast::ExprName,
    aliases: ImportAliasResolution,
) -> Option<ty_python_core::definition::Definition<'db>> {
    use ty_python_semantic::types::ide_support::{ResolvedDefinition, definitions_for_name};
    let bindings = definitions_for_name(model, name.id.as_str(), name.into(), aliases);
    let [ResolvedDefinition::Definition(definition)] = bindings.as_slice() else {
        return None;
    };
    Some(*definition)
}

fn is_call_shape_rule(rule: &str) -> bool {
    !matches!(rule, "invalid-argument-type" | "no-matching-overload")
        && CALL_ARGUMENT_RULES.contains(&rule)
}

/// ty 1.x renamed and split rules that Imre's diagnostic handling is keyed on. Map each
/// current rule to the family name used throughout this module, so a split rule (for
/// example `missing-union-attribute`, once part of `unresolved-attribute`) keeps the
/// handling its family had.
pub(crate) fn legacy_rule(name: &str) -> &str {
    match name {
        "import-not-found" | "missing-module-member" => "unresolved-import",
        "missing-attribute" | "missing-union-attribute" => "unresolved-attribute",
        "invalid-explicit-return" | "invalid-implicit-return" | "invalid-generator-return-type" => {
            "invalid-return-type"
        }
        "invalid-implicit-return-in-function-with-stub-body" => "empty-body",
        "not-callable" => "call-non-callable",
        "abstract-method-call" => "call-abstract-method",
        other => other,
    }
}

/// Whether a diagnostic id belongs to the legacy rule family `name`.
pub(crate) fn is_legacy_rule(id: &str, name: &str) -> bool {
    legacy_rule(id) == name
}

/// Every registered rule in the legacy family `name`.
fn rule_family(registry: &LintRegistry, name: &str) -> Vec<ty_python_semantic::lint::LintId> {
    let family: Vec<_> = registry
        .lints()
        .iter()
        .copied()
        .filter(|lint| legacy_rule(lint.name().as_str()) == name)
        .collect();
    assert!(!family.is_empty(), "no registered ty lint in family {name}");
    family
}

const POST_PIN_STATIC_ONLY_RULES: &[&str] = &[
    "abstract-class-instantiation",
    "incompatible-attribute-override",
    "incompatible-method-override",
    "incompatible-mutable-override",
    "incompatible-property-override",
];

const CALL_ARGUMENT_RULES: &[&str] = &[
    "invalid-argument-type",
    "missing-argument",
    "no-matching-overload",
    "too-many-positional-arguments",
    "unknown-argument",
    "positional-only-parameter-as-kwarg",
    "parameter-already-assigned",
];

/// Only exclude the exact ty diagnostic already checked by native lowering.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(crate) enum CheckedDiagnostic {
    AbstractClassCall(TextRange),
    FrameScalarStore(TextRange),
    UnboundLocalRead(TextRange),
    Decorator(TextRange),
    RuntimeOverload(TextRange),
    OptionalLockContext(TextRange),
    Call(TextRange),
    NonCallable(TextRange),
    InertReturn(TextRange),
    PartialSignature(TextRange),
    /// A concrete native operand matched this written parameter or store.
    NativeOperand {
        operand: TextRange,
        module: usize,
        annotation: TextRange,
    },
    NativeReturn(TextRange),
    DictDeletion(TextRange),
    DeferredNames(TextRange),
    Keyword(TextRange),
    CheckedIndexRead(TextRange),
    MissingArgument(TextRange),
    BuiltinImport(TextRange),
    BuiltinAttribute(TextRange),
    ExcessArgument(TextRange),
    PositionalKeyword(TextRange),
    ArgumentType(TextRange),
    RepeatedKeyword(TextRange),
    NonIterableSpread(TextRange),
    CallableKey(TextRange),
}

impl CheckedDiagnostic {
    pub(crate) fn sort_key(self) -> (TextSize, TextSize, u8) {
        let (range, kind) = match self {
            Self::AbstractClassCall(range) => (range, 9),
            Self::FrameScalarStore(range) => (range, 17),
            Self::UnboundLocalRead(range) => (range, 10),
            Self::Decorator(range) => (range, 0),
            Self::OptionalLockContext(range) => (range, 7),
            Self::Call(range) => (range, 1),
            Self::NonCallable(range) => (range, 12),
            Self::Keyword(range) => (range, 2),
            Self::CheckedIndexRead(range) => (range, 3),
            Self::RepeatedKeyword(range) => (range, 11),
            Self::DictDeletion(range) => (range, 8),
            Self::MissingArgument(range) => (range, 4),
            Self::BuiltinImport(range) => (range, 5),
            Self::BuiltinAttribute(range) => (range, 14),
            Self::ExcessArgument(range) => (range, 6),
            Self::InertReturn(range) => (range, 13),
            Self::PartialSignature(range) => (range, 18),
            Self::PositionalKeyword(range) => (range, 7),
            Self::DeferredNames(range) => (range, 9),
            Self::NonIterableSpread(range) => (range, 10),
            Self::RuntimeOverload(range) => (range, 12),
            Self::CallableKey(range) => (range, 16),
            Self::ArgumentType(range) => (range, 15),
            Self::NativeOperand { operand, .. } => (operand, 19),
            Self::NativeReturn(range) => (range, 20),
        };
        (range.start(), range.end(), kind)
    }

    fn covers(self, diagnostic: &str, range: TextRange) -> bool {
        match self {
            Self::AbstractClassCall(call) | Self::CallableKey(call) => {
                diagnostic == "call-non-callable" && call == range
            }
            Self::FrameScalarStore(value) => diagnostic == "invalid-assignment" && value == range,
            Self::UnboundLocalRead(read) => diagnostic == "unresolved-reference" && read == range,
            Self::Decorator(decorator) => {
                diagnostic == "no-matching-overload" && decorator.contains_range(range)
            }
            Self::Call(call) => diagnostic == "no-matching-overload" && call == range,
            Self::NonCallable(call) => diagnostic == "call-non-callable" && call == range,
            Self::InertReturn(annotation) => diagnostic == "empty-body" && annotation == range,
            Self::NativeReturn(_) => false,
            Self::NativeOperand { .. } => false, // Requires a matching declaration as well.
            Self::PartialSignature(operand) => {
                operand == range
                    && matches!(diagnostic, "invalid-argument-type" | "invalid-return-type")
            }
            Self::DictDeletion(target) => diagnostic == "not-subscriptable" && target == range,
            Self::RuntimeOverload(name) => diagnostic == "invalid-overload" && name == range,
            Self::DeferredNames(operand) => {
                diagnostic == "unresolved-reference" && operand.contains_range(range)
            }
            Self::OptionalLockContext(expr) => {
                diagnostic == "invalid-context-manager" && expr == range
            }
            Self::Keyword(keyword) => diagnostic == "unknown-argument" && keyword == range,
            Self::RepeatedKeyword(keyword) => {
                diagnostic == "parameter-already-assigned" && keyword == range
            }
            Self::PositionalKeyword(keyword) => {
                diagnostic == "positional-only-parameter-as-kwarg" && keyword == range
            }
            Self::CheckedIndexRead(read) => diagnostic == "not-subscriptable" && read == range,
            Self::NonIterableSpread(value) => diagnostic == "not-iterable" && value == range,
            Self::MissingArgument(call) => diagnostic == "missing-argument" && call == range,
            Self::BuiltinImport(name) => diagnostic == "unresolved-import" && name == range,
            Self::ArgumentType(arg) => diagnostic == "invalid-argument-type" && arg == range,
            Self::BuiltinAttribute(name) => diagnostic == "unresolved-attribute" && name == range,
            Self::ExcessArgument(arg) => {
                diagnostic == "too-many-positional-arguments" && arg == range
            }
        }
    }
}

/// Files made only of imports and scalar bindings have no call or return sites.
/// Other files can still resolve the names these modules export.
fn fallback_data_module(db: &dyn ruff_db::Db, parsed: &ParsedModuleRef) -> bool {
    fn binding(stmt: &Stmt) -> bool {
        let valid_alias = |alias: &ruff_python_ast::Alias| {
            let bound = alias.asname.as_ref().unwrap_or(&alias.name);
            alias.name.as_str() != "*" && bound.split('.').next() != Some("__debug__")
        };
        match stmt {
            Stmt::Import(import) => !import.is_lazy && import.names.iter().all(valid_alias),
            Stmt::ImportFrom(import) => {
                !import.is_lazy
                    && import
                        .module
                        .as_ref()
                        .is_none_or(|module| module.as_str() != "__future__")
                    && import.names.iter().all(valid_alias)
            }
            Stmt::Assign(assign) => {
                (assign.value.is_literal_expr() || assign.value.is_name_expr())
                    && assign.targets.iter().all(|target| {
                        target
                            .as_name_expr()
                            .is_some_and(|name| name.id.as_str() != "__debug__")
                    })
            }
            Stmt::Pass(_) => true,
            Stmt::Expr(expr) => expr.value.is_string_literal_expr(),
            _ => false,
        }
    }

    !parsed.has_syntax_errors()
        && parsed.syntax().body.iter().all(|stmt| {
            if let Stmt::Try(guard) = stmt {
                let [ruff_python_ast::ExceptHandler::ExceptHandler(handler)] =
                    guard.handlers.as_slice()
                else {
                    return false;
                };
                !guard.is_star
                    && guard.orelse.is_empty()
                    && guard.finalbody.is_empty()
                    && handler.name.is_none()
                    && handler.type_.as_deref().is_some_and(Expr::is_name_expr)
                    && guard.body.iter().all(binding)
                    && handler.body.iter().all(binding)
            } else {
                binding(stmt)
            }
        })
        // Suppression comments can have diagnostics of their own.
        && !parsed
            .tokens(db)
            .iter()
            .any(|token| token.kind() == TokenKind::Comment)
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct CheckedError {
    rule: DiagnosticId,
    range: Option<TextRange>,
    declaration: Option<(File, TextRange)>,
    rendered: String,
}

/// The fixed report already has the declaration and the checked operand. Straight-line
/// dead code has an unconditional constraint in the owner's existing use-def map.
fn dormant_operand<'db>(
    db: &'db dyn ty_python_core::Db,
    index: &ty_python_core::SemanticIndex<'db>,
    scope: FileScopeId,
    operand: TextRange,
    excluded: impl FnOnce() -> bool,
) -> bool {
    use ty_python_core::reachability_constraints::ScopedReachabilityConstraintId as Reachability;
    let mut conditional = false;
    for (scope, _) in index.ancestor_scopes(scope) {
        for (range, condition) in index.use_def_map(db, scope).range_reachability() {
            if range.contains_range(operand) {
                if condition == Reachability::ALWAYS_FALSE {
                    return true;
                }
                conditional |= condition != Reachability::ALWAYS_TRUE;
            }
        }
    }
    conditional && excluded()
}

/// Only the selected scopes of this file participate in its residual result. An edit to
/// another file invalidates it only when one of the types read here actually changes.
#[salsa::tracked(returns(ref))]
fn dormant_returns(
    db: &dyn Db,
    file: File,
    scopes: Vec<FileScopeId>,
    skipped: Vec<TextRange>,
) -> Option<String> {
    let source = db.program_file(file);
    let index = ty_python_core::semantic_index(db, source);
    let parsed = ruff_db::parsed::parsed_module(db, source.python_file(db)).load(db);
    let mut functions = scopes
        .into_iter()
        .filter_map(|scope| {
            let ty_python_core::scope::NodeWithScopeKind::Function(node) =
                index.scope(scope).node()
            else {
                return None;
            };
            let function = node.node(&parsed);
            (!skipped.iter().any(|r| r.contains_range(function.range()))
                && !index.is_in_type_checking_block(scope, function.range()))
            .then_some((scope, function))
        })
        .peekable();
    functions.peek()?;
    let dead = ty_python_semantic::types::ide_support::unreachable_ranges(db, source);
    if dead.is_empty() {
        return None;
    }
    let model = SemanticModel::new(db, source);
    functions.find_map(|(scope, function)| {
        let dead = &dead[dead.partition_point(|r| r.range.end() <= function.start())..];
        let dead = &dead[..dead.partition_point(|r| r.range.start() < function.end())];
        if dead.is_empty() {
            return None;
        }
        let expected = annotation_type(db, &model, function.returns.as_deref()?);
        explicit_returns(function).into_iter().find_map(|ret| {
            let site = ret.range();
            if !dead.iter().any(|r| r.range.contains_range(site))
                || skipped.iter().any(|r| r.contains_range(site))
                || index.is_in_type_checking_block(scope, site)
            {
                return None;
            }
            let value = ret.value.as_deref();
            // A special method may decline an operand its annotation already excludes.
            if matches!(value, Some(Expr::Name(name)) if name.id.as_str() == "NotImplemented") {
                return None;
            }
            let operand = value.map_or(site, Ranged::range);
            let actual = match value {
                Some(value) => value.inferred_type(&model)?,
                None => ty_python_semantic::types::Type::none(db, &model.program_environment()),
            };
            Session::scalar_contract_error(&model, expected?, &operand, actual, || false).map(
                |error| {
                    error
                        .with_path(Path::new(file.path(db).as_str()))
                        .to_string()
                },
            )
        })
    })
}

/// Fixed diagnostics and declaration diagnostics share one ty query and
/// independently filter its results. Signature edits need not rerun ty on
/// importers that did not read the changed declaration.
#[salsa::tracked(returns(ref))]
fn source_diagnostics(db: &dyn LiteralSourceDb, file: File) -> Vec<Diagnostic> {
    #[cfg(test)]
    FILE_CHECKS.with_borrow_mut(|checks| {
        if let Some(checks) = checks {
            checks.push(file.path(db).to_string());
        }
    });
    db.check_file(file)
}

/// A per-file result depends on the ty queries it actually read, including any other source
/// consulted to render a diagnostic. Every revision still requests the result for every file.
#[salsa::tracked(returns(ref))]
fn file_errors<'db>(db: &'db dyn LiteralSourceDb, checked: CheckedFile<'db>) -> Vec<CheckedError> {
    let file = checked.file(db);
    let checks = checked.checks(db);
    let full = matches!(checks, FileChecks::Full | FileChecks::DeclaredSignatures);
    let parse =
        || ruff_db::parsed::parsed_module(db, db.program_file(file).python_file(db)).load(db);
    let fallback = (!full).then(parse);
    if fallback
        .as_ref()
        .is_some_and(|parsed| fallback_data_module(db, parsed))
    {
        return Vec::new();
    }
    let skipped = checked.skipped(db);
    let overloads = checked.overloads(db);
    source_diagnostics(db, file)
        .iter()
        .filter(|diagnostic| {
            let rule = legacy_rule(diagnostic.id().as_str());
            // ty 1.x also reports a parameter repeated through a `**` mapping spread.
            // CPython raises TypeError when the call binds; ty 0.0.15 never reported it.
            if rule == "parameter-already-assigned"
                && diagnostic
                    .primary_span()
                    .and_then(|span| span.range())
                    .is_some_and(|range| {
                        ruff_db::source::source_text(db, file)
                            .get(range.start().to_usize()..)
                            .is_some_and(|text| text.starts_with("**"))
                    })
            {
                return false;
            }
            if checks == FileChecks::Full
                && matches!(
                    rule,
                    "invalid-assignment" | "invalid-argument-type" | "invalid-return-type"
                )
            {
                return false;
            }
            if !full
                && !matches!(rule, "invalid-assignment" | "invalid-return-type")
                && !CALL_ARGUMENT_RULES.contains(&rule)
                && !(checks == FileChecks::DecoratorFactories && rule == "call-non-callable")
            {
                return false;
            }
            let check_argument = match checks {
                FileChecks::Full => {
                    matches!(rule, "too-many-positional-arguments" | "missing-argument")
                }
                FileChecks::DeclaredSignatures => is_call_shape_rule(rule),
                _ => CALL_ARGUMENT_RULES.contains(&rule),
            };
            diagnostic.severity() >= Severity::Error
                && !correlated_calls::explains(db, file, diagnostic)
                && fallback.as_ref().is_none_or(|parsed| {
                    legacy_rule(diagnostic.id().as_str()) != "invalid-assignment"
                        || checked.first_party(db)
                            && diagnostic
                                .primary_span()
                                .and_then(|span| span.range())
                                .and_then(|range| contract_initializer(db, file, parsed, range))
                                .is_some()
                })
                && !diagnostic
                    .primary_span()
                    .and_then(|span| span.range())
                    .is_some_and(|range| {
                        skipped.iter().any(|scope| scope.contains_range(range))
                            || (check_argument && runtime_argument(db, checked, range, rule))
                            || (rule == "invalid-return-type" && checked.originals(db).is_some()
                                && overloads.contains(&CheckedDiagnostic::NativeReturn(range))
                                && native_annotation(db, file, range, true))
                            || (rule == "invalid-return-type" && returns_builtin_module_names(db, file, range))
                            || (rule == "invalid-assignment" && weak_proxy_field(db, file, range))
                            // ty also reports implicit None returns at the annotation span.
                            || (checks != FileChecks::DeclaredSignatures
                                && is_legacy_rule(diagnostic.id().as_str(), "invalid-return-type")
                                && diagnostic.headline_message()
                                    == "Return type does not match returned value"
                                && contextmanager_annotation(db, file, range))
                            || overloads
                                .iter()
                                .any(|scope| scope.covers(legacy_rule(diagnostic.id().as_str()), range))
                    })
        })
        .filter_map(|diagnostic| {
            let range = primary_range(diagnostic, file);
            let declaration = match checked.declarations(db) {
                Some(sources) if is_legacy_rule(diagnostic.id().as_str(), "invalid-argument-type") => {
                    let parameter = declared_parameter(diagnostic, sources.parameters(db));
                    if parameter.is_none()
                        && !has_declared_nominal_target(
                            db,
                            file,
                            diagnostic,
                            sources.class_files(db),
                        )
                    {
                        return None;
                    }
                    parameter
                }
                Some(sources) if is_legacy_rule(diagnostic.id().as_str(), "invalid-assignment") => {
                    let declaration = range.and_then(|range| {
                        stores::assignment_declaration(
                            db,
                            file,
                            &parse(),
                            range,
                            sources.program_files(db),
                        )
                    });
                    if declaration.is_none()
                        && !has_declared_nominal_target(
                            db,
                            file,
                            diagnostic,
                            sources.class_files(db),
                        )
                    {
                        return None;
                    }
                    declaration
                }
                _ if checks == FileChecks::DeclaredSignatures
                    && matches!(
                        legacy_rule(diagnostic.id().as_str()),
                        "invalid-return-type" | "empty-body"
                    ) =>
                {
                    let scope = return_scope(db, file, range?)?;
                    checked.result_scopes(db).binary_search(&scope).ok()?;
                    None
                }
                Some(_) if is_legacy_rule(diagnostic.id().as_str(), "invalid-parameter-default") => None,
                Some(_) if is_call_shape_rule(legacy_rule(diagnostic.id().as_str())) && range.is_some() => None,
                Some(_)
                    if is_legacy_rule(diagnostic.id().as_str(), "unresolved-import")
                        && signature_uses_guarded_import(db, file, range?, |function| {
                            !skipped.iter().any(|r| r.contains_range(function))
                        }) =>
                {
                    None
                }
                Some(_) => return None,
                // A reached installed function contributes only its own explicit return sites.
                None if checks == FileChecks::DeclaredSignatures => return None,
                None if is_legacy_rule(diagnostic.id().as_str(), "invalid-argument-type") =>
                {
                    parameter_labels(diagnostic).find_map(|(owner, range)| {
                        use ruff_python_ast::{AnyNodeRef, find_node::covering_node};
                        let parsed = ruff_db::parsed::parsed_module(
                            db,
                            db.program_file(owner).python_file(db),
                        )
                        .load(db);
                        let nodes = covering_node(parsed.syntax().into(), range);
                        nodes.ancestors().find_map(|node| match node {
                            AnyNodeRef::Parameter(parameter) if parameter.annotation.is_some() => {
                                Some((owner, parameter.range()))
                            }
                            _ => None,
                        })
                    })
                }
                None => None,
            };
            // Native narrowing can be stronger than ty's approximation. It
            // applies only to the operand and the declaration actually checked.
            if let (Some(sources), Some((owner, parameter)), Some(range)) =
                (checked.originals(db), declaration, range)
                && overloads.iter().any(|proof| matches!(proof,
                    CheckedDiagnostic::NativeOperand { operand, module, annotation }
                    if *operand == range && parameter.contains_range(*annotation)
                        && sources.files(db).contains(&(*module, owner))
                        && native_annotation(db, owner, *annotation, false)))
            {
                return None;
            }
            Some(CheckedError {
                rule: diagnostic.id(),
                range,
                declaration,
                rendered: diagnostic
                    .display(
                        &(db as &dyn ruff_db::Db),
                        &DisplayDiagnosticConfig::new("imre"),
                    )
                    .to_string(),
            })
        })
        .collect()
}

/// Retain ty's failed import at the original binding when a written signature uses it.
/// Missing members point to an individual alias. Missing providers point to the module.
fn signature_uses_guarded_import(
    db: &dyn Db,
    file: File,
    range: TextRange,
    selected: impl Fn(TextRange) -> bool,
) -> bool {
    use ruff_python_ast::{AnyNodeRef, find_node::covering_node};
    use ty_python_semantic::types::ide_support::{ImportAliasResolution, definitions_for_name};

    let source = db.program_file(file);
    let parsed = ruff_db::parsed::parsed_module(db, source.python_file(db)).load(db);
    let nodes = covering_node(parsed.syntax().into(), range);
    let Some(from) = nodes.ancestors().find_map(AnyNodeRef::stmt_import_from) else {
        return false;
    };
    let index = ty_python_core::semantic_index(db, source);
    let model = SemanticModel::new(db, source);
    from.names.iter().any(|alias| {
        if range != alias.range()
            && range != from.module.as_ref().map_or(from.range(), Ranged::range)
        {
            return false;
        }
        let Some(import) = index.try_definition(db, alias) else {
            return false;
        };
        let scope = import.file_scope(db);
        if !index.is_in_type_checking_block(scope, alias.range()) {
            return false;
        }
        let local = alias.asname.as_ref().unwrap_or(&alias.name);
        let mut uses = |model: &SemanticModel<'_>, operand: &Expr| {
            let Some(name) = operand.as_name_expr().filter(|n| n.id == local.id) else {
                return false;
            };
            if let Some(def) = shipped_exports::binding_at_use(db, file, operand) {
                return def == import;
            }
            // Postponed names may have no use ID. Navigation includes earlier
            // assignments too, so require a binding still live at scope exit.
            index
                .use_def_map(db, scope)
                .end_of_scope_bindings(import.place(db))
                .any(|b| b.binding.definition() == Some(import))
                && definitions_for_name(
                    model,
                    name.id.as_str(),
                    name.into(),
                    ImportAliasResolution::PreserveAliases,
                )
                .iter()
                .any(|def| def.definition() == Some(import))
        };
        index.scope_ids().any(|scope| {
            let Some(owner) = scope.node(db).as_function() else {
                return false;
            };
            let f = owner.node(&parsed);
            selected(f.range())
                && !index.is_in_type_checking_block(scope.file_scope_id(db), f.range())
                && f.parameters
                    .iter()
                    .filter_map(|p| p.annotation())
                    .chain(f.returns.as_deref())
                    .any(|annotation| any_annotation_operand(&model, annotation, &mut uses))
        })
    })
}

/// Explicit scalar and list-comprehension initializers retain their annotated
/// contracts when another operation requires Python object storage.
fn contract_initializer(
    db: &dyn Db,
    file: File,
    parsed: &ParsedModuleRef,
    range: TextRange,
) -> Option<TextRange> {
    use ruff_python_ast::{AnyNodeRef, find_node::covering_node};

    let nodes = covering_node(parsed.syntax().into(), range);
    let mut ancestors = nodes.ancestors();
    let assignment = ancestors.find_map(|node| match node {
        AnyNodeRef::StmtAnnAssign(assignment) => Some(assignment),
        _ => None,
    })?;
    let value = assignment.value.as_deref()?;
    let comprehension = matches!(value, Expr::ListComp(_));
    if !assignment.target.is_name_expr()
        || value.range() != range
        || !(comprehension
            || matches!(
                value,
                Expr::NumberLiteral(_)
                    | Expr::BooleanLiteral(_)
                    | Expr::StringLiteral(_)
                    | Expr::BytesLiteral(_)
            ))
    {
        return None;
    }
    // A metaclass can interpret annotated class attributes as schema fields.
    if ancestors
        .find(|node| {
            matches!(
                node,
                AnyNodeRef::StmtFunctionDef(_) | AnyNodeRef::StmtClassDef(_)
            )
        })
        .is_some_and(|node| matches!(node, AnyNodeRef::StmtClassDef(_)))
    {
        return None;
    }
    let model = SemanticModel::new(db, db.program_file(file));
    let declared = annotation_type(db, &model, &assignment.annotation)?;
    (comprehension || concrete_scalar(db, &model.program_environment(), declared))
        .then(|| assignment.annotation.range())
}

fn annotation_type<'db>(
    db: &'db dyn Db,
    model: &SemanticModel<'db>,
    annotation: &Expr,
) -> Option<ty_python_semantic::types::Type<'db>> {
    use ty_python_semantic::types::Type;

    let mut declared = annotation.inferred_type(model)?;
    let env = model.program_environment();
    let mut seen = std::collections::HashSet::new();
    while let Type::TypeAlias(alias) = declared {
        let (definition, value) = with_alias_value(db, &env, alias, |definition, _, _, value| {
            (definition, value)
        })?;
        if !seen.insert(definition) {
            return None;
        }
        declared = value;
    }
    Some(declared)
}

fn with_alias_value<'db, T>(
    db: &'db dyn Db,
    env: &ty_python_semantic::types::ProgramEnvironment<'db>,
    alias: ty_python_semantic::types::TypeAliasType<'db>,
    visit: impl FnOnce(
        ty_python_core::definition::Definition<'db>,
        &SemanticModel<'db>,
        &Expr,
        ty_python_semantic::types::Type<'db>,
    ) -> T,
) -> Option<T> {
    use ty_python_core::definition::DefinitionKind;
    use ty_python_semantic::types::{KnownInstanceType, Type, TypeDefinition};

    let object = Type::KnownInstance(KnownInstanceType::TypeAliasType(alias));
    let TypeDefinition::TypeAlias(definition) = object.definition(db, env)? else {
        return None;
    };
    let DefinitionKind::TypeAlias(node) = definition.kind(db) else {
        return None;
    };
    let parsed = ruff_db::parsed::parsed_module(db, definition.python_file(db)).load(db);
    let model = SemanticModel::new(db, definition.program_file(db));
    let expression = node.node(&parsed).value.as_ref();
    let value = expression.inferred_type(&model)?;
    // A malformed cycle may recover a scalar during expansion. Keep its declared RHS authoritative.
    if !matches!(value, Type::TypeAlias(_)) && value != alias.value_type(db) {
        return None;
    }
    Some(visit(definition, &model, expression, value))
}

/// Storage equality cannot prove a nominal brand or a literal value.
fn native_annotation(db: &dyn Db, file: File, range: TextRange, result: bool) -> bool {
    use ruff_python_ast::{AnyNodeRef, find_node::covering_node};
    use ty_python_semantic::types::Type;

    let program = db.program_file(file);
    let parsed = ruff_db::parsed::parsed_module(db, program.python_file(db)).load(db);
    let nodes = covering_node(parsed.syntax().into(), range);
    let annotation = nodes.ancestors().find_map(|node| match node {
        AnyNodeRef::StmtFunctionDef(function) if result => function.returns.as_deref(),
        AnyNodeRef::Parameter(parameter) if !result => parameter.annotation.as_deref(),
        AnyNodeRef::StmtAnnAssign(stmt) if !result => Some(stmt.annotation.as_ref()),
        _ => None,
    });
    annotation.is_some_and(|annotation| {
        !any_annotation_operand(
            &SemanticModel::new(db, program),
            annotation,
            &mut |model, expr| {
                matches!(
                    annotation_type(db, model, expr),
                    Some(Type::NewTypeInstance(_) | Type::LiteralValue(_))
                )
            },
        )
    })
}

fn source_class_annotation(
    db: &dyn Db,
    file: File,
    range: TextRange,
    class_files: &[File],
) -> bool {
    use ruff_python_ast::{AnyNodeRef, find_node::covering_node};

    let program = db.program_file(file);
    let parsed = ruff_db::parsed::parsed_module(db, program.python_file(db)).load(db);
    let nodes = covering_node(parsed.syntax().into(), range);
    let Some(annotation) = nodes.ancestors().find_map(|node| match node {
        AnyNodeRef::Parameter(parameter) => parameter.annotation.as_deref(),
        AnyNodeRef::StmtAnnAssign(assignment) => Some(assignment.annotation.as_ref()),
        _ => None,
    }) else {
        return false;
    };
    if annotation.range() != range {
        return false;
    }
    contains_source_class(
        db,
        &SemanticModel::new(db, program),
        annotation,
        class_files,
        &mut std::collections::HashSet::new(),
    )
}

fn any_annotation_operand<'db>(
    model: &SemanticModel<'db>,
    annotation: &Expr,
    visit: &mut dyn FnMut(&SemanticModel<'db>, &Expr) -> bool,
) -> bool {
    ruff_python_ast::helpers::any_over_expr(annotation, |operand| {
        if let Expr::StringLiteral(text) = operand {
            return model
                .enter_string_annotation(text)
                .is_some_and(|(parsed, inner)| {
                    any_annotation_operand(&inner, &parsed.syntax().body, visit)
                });
        }
        visit(model, operand)
    })
}

fn contains_source_class<'db>(
    db: &'db dyn Db,
    model: &SemanticModel<'db>,
    annotation: &Expr,
    class_files: &[File],
    aliases: &mut std::collections::HashSet<ty_python_core::definition::Definition<'db>>,
) -> bool {
    use ty_python_semantic::types::{Type, TypeDefinition};

    let env = model.program_environment();
    let source_class = |ty: Type<'_>| {
        matches!(ty.definition(db, &env), Some(TypeDefinition::StaticClass(class))
            if class_files.binary_search(&class.file(db)).is_ok())
    };
    any_annotation_operand(model, annotation, &mut |model, operand| {
        if !matches!(operand, Expr::Name(_) | Expr::Attribute(_)) {
            return false;
        }
        match operand.inferred_type(model) {
            Some(Type::TypeAlias(alias)) => {
                with_alias_value(db, &env, alias, |definition, model, value, _| {
                    aliases.insert(definition)
                        && contains_source_class(db, model, value, class_files, aliases)
                })
                .unwrap_or(false)
            }
            Some(Type::Union(union)) => union.elements(db).iter().copied().any(source_class),
            Some(ty) => source_class(ty),
            None => false,
        }
    })
}

/// Resolve the source declaration for the operand that ty actually rejected.
fn has_declared_nominal_target(
    db: &dyn Db,
    file: File,
    diagnostic: &Diagnostic,
    class_files: &[File],
) -> bool {
    use ruff_python_ast::{AnyNodeRef, find_node::covering_node};

    if class_files.is_empty() {
        return false;
    }
    let assignment = is_legacy_rule(diagnostic.id().as_str(), "invalid-assignment");
    if assignment
        && diagnostic
            .annotations()
            .iter()
            .filter(|label| !label.is_primary())
            .any(|label| {
                let span = label.get_span();
                let ruff_db::diagnostic::UnifiedFile::Ty(owner) = span.file() else {
                    return false;
                };
                span.range()
                    .is_some_and(|range| source_class_annotation(db, *owner, range, class_files))
            })
    {
        return true;
    }
    let Some(range) = primary_range(diagnostic, file) else {
        return false;
    };
    let program = db.program_file(file);
    let parsed = ruff_db::parsed::parsed_module(db, program.python_file(db)).load(db);
    let nodes = covering_node(parsed.syntax().into(), range);
    let model = SemanticModel::new(db, program);
    nodes
        .ancestors()
        .find_map(|node| match node {
            AnyNodeRef::StmtAssign(statement) if assignment => {
                Some(statement.targets.iter().any(|target| {
                    if range != target.range()
                        && range != statement.range()
                        && range != statement.value.range()
                    {
                        return false;
                    }
                    let place = match target {
                        Expr::Attribute(_) => target,
                        Expr::Subscript(item) => item.value.as_ref(),
                        _ => return false,
                    };
                    declared_nominal_place(db, &model, place, class_files)
                }))
            }
            AnyNodeRef::ExprCall(call)
                if !assignment && call.arguments.range().contains_range(range) =>
            {
                Some(call.func.as_attribute_expr().is_some_and(|method| {
                    declared_nominal_place(db, &model, &method.value, class_files)
                }))
            }
            _ => None,
        })
        .unwrap_or(false)
}

fn property_accessor<'db>(
    db: &'db dyn Db,
    definition: ty_python_core::definition::Definition<'db>,
    context: ruff_python_ast::ExprContext,
) -> Option<ty_python_core::definition::Definition<'db>> {
    use ruff_python_ast::ExprContext;
    use ty_python_core::definition::DefinitionKind;
    use ty_python_semantic::types::{Type, TypeDefinition};

    let source = db.program_file(definition.file(db));
    let parsed = ruff_db::parsed::parsed_module(db, source.python_file(db)).load(db);
    let model = SemanticModel::new(db, source);
    let ty = match definition.kind(db) {
        DefinitionKind::Function(function) => function.node(&parsed).inferred_type(&model),
        DefinitionKind::Assignment(assignment) => assignment.value(&parsed).inferred_type(&model),
        DefinitionKind::AnnotatedAssignment(assignment) => {
            assignment.value(&parsed)?.inferred_type(&model)
        }
        _ => None,
    };
    let Type::PropertyInstance(property) = ty? else {
        return None;
    };
    let accessor = match context {
        ExprContext::Load => property.getter(db),
        ExprContext::Store => property.setter(db),
        _ => None,
    }?;
    match accessor.definition(db, &model.program_environment()) {
        Some(TypeDefinition::Function(function)) => Some(function),
        _ => None,
    }
}

fn declared_nominal_place<'db>(
    db: &'db dyn Db,
    model: &SemanticModel<'db>,
    receiver: &Expr,
    class_files: &[File],
) -> bool {
    let source_class = |file, annotation: &Expr| {
        contains_source_class(
            db,
            &SemanticModel::new(db, file),
            annotation,
            class_files,
            &mut std::collections::HashSet::new(),
        )
    };
    let declared = |definition: ty_python_core::definition::Definition<'db>| {
        use ty_python_core::definition::DefinitionKind;

        let source = definition.program_file(db);
        let parsed = ruff_db::parsed::parsed_module(db, source.python_file(db)).load(db);
        let annotation = match definition.kind(db) {
            DefinitionKind::AnnotatedAssignment(field) => Some(field.annotation(&parsed)),
            DefinitionKind::Parameter(parameter) => parameter.annotation(&parsed),
            _ => None,
        };
        annotation.is_some_and(|annotation| source_class(source, annotation))
    };
    if let Expr::Attribute(attribute) = receiver {
        return ty_python_semantic::definitions_for_attribute(model, attribute)
            .iter()
            .any(|declaration| {
                let ty_python_semantic::ResolvedDefinition::Definition(definition) = declaration
                else {
                    return false;
                };
                if let Some(accessor) = property_accessor(db, *definition, attribute.ctx)
                    && let ty_python_core::definition::DefinitionKind::Function(function) =
                        accessor.kind(db)
                {
                    let source = db.program_file(accessor.file(db));
                    let parsed =
                        ruff_db::parsed::parsed_module(db, source.python_file(db)).load(db);
                    let function = function.node(&parsed);
                    let annotation = match attribute.ctx {
                        ruff_python_ast::ExprContext::Load => function.returns.as_deref(),
                        ruff_python_ast::ExprContext::Store => function
                            .parameters
                            .posonlyargs
                            .iter()
                            .chain(&function.parameters.args)
                            .nth(1)
                            .map(|parameter| &parameter.parameter)
                            .or(function.parameters.vararg.as_deref())
                            .and_then(|parameter| parameter.annotation.as_deref()),
                        _ => None,
                    };
                    return annotation.is_some_and(|annotation| source_class(source, annotation));
                }
                declared(*definition)
            });
    }
    let program = model.program_file();
    let index = ty_python_core::semantic_index(db, program);
    let Some(scope) = index.try_expression_scope_id(receiver) else {
        return false;
    };
    let Some(use_id) = index.try_expression_use_id(receiver.into()) else {
        return false;
    };
    let map = index.use_def_map(db, scope);
    map.bindings_at_use(use_id)
        .filter_map(|entry| entry.binding.definition())
        .any(|binding| {
            declared(binding)
                || map
                    .declarations_at_binding(binding)
                    .filter_map(|entry| entry.declaration.definition())
                    .any(declared)
        })
}

fn concrete_scalar<'db>(
    db: &'db dyn Db,
    env: &ty_python_semantic::types::ProgramEnvironment<'db>,
    declared: ty_python_semantic::types::Type<'db>,
) -> bool {
    Session::scalar_layout(db, env, declared, ScalarMatch::Exact)
        .is_some_and(|layout| layout != crate::ir::Type::None)
}

fn primary_range(diagnostic: &Diagnostic, file: File) -> Option<TextRange> {
    let span = diagnostic.primary_span()?;
    (span.file() == &ruff_db::diagnostic::UnifiedFile::Ty(file))
        .then(|| span.range())
        .flatten()
}

pub(crate) fn explicit_returns(
    function: &ruff_python_ast::StmtFunctionDef,
) -> Vec<&ruff_python_ast::StmtReturn> {
    use ruff_python_ast::statement_visitor::StatementVisitor;
    let mut exits = ruff_python_ast::helpers::ReturnStatementVisitor::default();
    exits.visit_body(&function.body);
    exits.returns
}

/// A typed constructor field can hold a weak proxy to its declared record.
fn weak_proxy_field(db: &dyn Db, file: File, range: TextRange) -> bool {
    use ruff_python_ast::{AnyNodeRef, find_node::covering_node};
    use ty_python_semantic::types::Type;
    let program = db.program_file(file);
    let parsed = ruff_db::parsed::parsed_module(db, program.python_file(db)).load(db);
    if !parsed.syntax().range().contains_range(range) {
        return false;
    }
    let nodes = covering_node(parsed.syntax().into(), range);
    let mut parents = nodes.ancestors();
    let Some(field) = parents.find_map(|node| match node {
        AnyNodeRef::StmtAnnAssign(field) => Some(field),
        _ => None,
    }) else {
        return false;
    };
    let Some(Expr::Call(call)) = field.value.as_deref() else {
        return false;
    };
    let model = SemanticModel::new(db, program);
    let Some(expected @ Type::NominalInstance(_)) = annotation_type(db, &model, &field.annotation)
    else {
        return false;
    };
    call.range() == range
        && field.target.is_attribute_expr()
        && parents.find_map(|node| match node {
            AnyNodeRef::StmtFunctionDef(f) => Some(f.name.as_str()),
            _ => None,
        }) == Some("__init__")
        && resolves_to_stdlib_function(&model, &call.func, "_weakref", "proxy")
        && call
            .arguments
            .args
            .first()
            .and_then(|arg| arg.inferred_type(&model))
            == Some(expected)
}

/// Typeshed describes sys.builtin_module_names as Sequence[str]. The sealed
/// provider supplies a tuple. Narrow only a diagnostic on that exact export.
fn returns_builtin_module_names(db: &dyn Db, file: File, range: TextRange) -> bool {
    use ruff_python_ast::{AnyNodeRef, find_node::covering_node};
    use ty_python_semantic::types::{KnownClass, Type};
    let program = db.program_file(file);
    let parsed = ruff_db::parsed::parsed_module(db, program.python_file(db)).load(db);
    if !parsed.syntax().range().contains_range(range) {
        return false;
    }
    let nodes = covering_node(parsed.syntax().into(), range);
    let mut parents = nodes.ancestors();
    let Some(value) = parents.find_map(|node| match node {
        AnyNodeRef::StmtReturn(ret) => ret.value.as_deref().filter(|v| v.range() == range),
        _ => None,
    }) else {
        return false;
    };
    let model = SemanticModel::new(db, program);
    let provider = match value {
        Expr::Attribute(a) if a.attr.as_str() == "builtin_module_names" => {
            match a.value.inferred_type(&model) {
                Some(Type::ModuleLiteral(m)) => m.module(db).file(db),
                _ => None,
            }
        }
        Expr::Name(name) => {
            resolved_name_definition(&model, name, ImportAliasResolution::ResolveAliases)
                .filter(|d| {
                    let scope = d.file_scope(db);
                    scope.is_global()
                        && d.place(db).as_symbol().is_some_and(|id| {
                            let index =
                                ty_python_core::semantic_index(db, db.program_file(d.file(db)));
                            index.place_table(scope).symbol_id("builtin_module_names") == Some(id)
                        })
                })
                .map(|d| d.file(db))
        }
        _ => None,
    };
    if provider.is_none()
        || provider != ruff_db::files::vendored_path_to_file(db, "stdlib/sys/__init__.pyi").ok()
    {
        return false;
    }
    let Some(function) = parents.find_map(|node| match node {
        AnyNodeRef::StmtFunctionDef(f) => Some(f),
        _ => None,
    }) else {
        return false;
    };
    let env = model.program_environment();
    let tuple = Type::homogeneous_tuple(db, &env, KnownClass::Str.to_instance(db, &env));
    function
        .returns
        .as_deref()
        .and_then(|annotation| annotation_type(db, &model, annotation))
        == Some(tuple)
}

/// Resolve an explicit return, or the annotation where ty reports a bottom
/// function's implicit return, to its original scope.
fn return_scope(db: &dyn Db, file: File, range: TextRange) -> Option<FileScopeId> {
    use ruff_python_ast::{AnyNodeRef, find_node::covering_node};
    use ty_python_core::scope::NodeWithScopeRef;

    let program = db.program_file(file);
    let parsed = ruff_db::parsed::parsed_module(db, program.python_file(db)).load(db);
    let body = parsed.suite();
    let stmt = body.get(body.partition_point(|stmt| stmt.end() <= range.start()))?;
    if !stmt.range().contains_range(range) {
        return None;
    }
    let nodes = covering_node(AnyNodeRef::from(stmt), range);
    let mut explicit = false;
    let function = nodes.ancestors().find_map(|node| match node {
        AnyNodeRef::StmtReturn(_) => {
            explicit = true;
            None
        }
        AnyNodeRef::StmtFunctionDef(function) => Some(function),
        _ => None,
    })?;
    if !explicit {
        let annotation = function.returns.as_deref()?;
        if annotation.range() != range
            || !matches!(
                annotation_type(db, &SemanticModel::new(db, program), annotation),
                Some(ty_python_semantic::types::Type::Never)
            )
        {
            return None;
        }
    }
    Some(
        ty_python_core::semantic_index(db, program)
            .node_scope(NodeWithScopeRef::Function(function)),
    )
}

/// ty identifies the matched source parameter in an argument diagnostic. Use that
/// resolution for plain functions, constructors and methods, including inherited
/// and imported declarations. A runtime builtin has no project or SDK parameter.
fn declared_parameter(
    diagnostic: &Diagnostic,
    parameters: &[(File, TextRange)],
) -> Option<(File, TextRange)> {
    parameter_labels(diagnostic).find_map(|(owner, range)| {
        parameters
            .iter()
            .copied()
            .find(|(file, parameter)| *file == owner && parameter.contains_range(range))
    })
}

fn parameter_labels(diagnostic: &Diagnostic) -> impl Iterator<Item = (File, TextRange)> + '_ {
    diagnostic
        .sub_diagnostics()
        .iter()
        .flat_map(|sub| sub.annotations())
        .filter_map(|label| {
            let span = label.get_span();
            let ruff_db::diagnostic::UnifiedFile::Ty(owner) = span.file() else {
                return None;
            };
            (!label.is_primary()).then_some((*owner, span.range()?))
        })
}

/// Leave argument conversion on vendored callables to Python.
fn runtime_argument(
    db: &dyn LiteralSourceDb,
    checked: CheckedFile<'_>,
    range: TextRange,
    rule: &str,
) -> bool {
    use ruff_python_ast::{AnyNodeRef, find_node::covering_node};
    use ty_python_semantic::types::Type;
    let checks = checked.checks(db);
    let file = db.program_file(checked.file(db));
    let parsed = ruff_db::parsed::parsed_module(db, file.python_file(db)).load(db);
    let root = AnyNodeRef::from(parsed.syntax());
    let local_calls = matches!(
        checks,
        FileChecks::FunctionBodyCalls
            | FileChecks::NamedFunctionCalls
            | FileChecks::DeclaredSignatures
    );
    if !root.range().contains_range(range) {
        return local_calls;
    }
    let nodes = covering_node(root, range);
    // ty points to the entire call for missing arguments and overload mismatches.
    // An excess argument can itself be a call, in which case its parent owns the error.
    let whole_call = matches!(rule, "missing-argument" | "no-matching-overload");
    let Some(call) = nodes.ancestors().find_map(|node| {
        let AnyNodeRef::ExprCall(call) = node else {
            return None;
        };
        let owns_range = if whole_call {
            call.range() == range
        } else {
            call.arguments.range().contains_range(range)
        };
        owns_range.then_some(call)
    }) else {
        return local_calls;
    };
    if rule == "no-matching-overload"
        && checked.explicit_check(db)
        && checked.first_party(db)
        && crate::frontend::literal_replace_mismatch(call)
    {
        return false;
    }
    let model = SemanticModel::new(db, file);
    let callee = std::cell::LazyCell::new(|| call.func.inferred_type(&model));
    if matches!(rule, "too-many-positional-arguments" | "missing-argument")
        && callee.is_some_and(|callee| native_partial_call(&model, call, callee, range, rule))
    {
        return true;
    }
    if checks == FileChecks::Full {
        return false;
    }
    let declarations = checked.declarations(db);
    let named = if declarations.is_some() || is_call_shape_rule(rule) {
        call.func.as_name_expr().and_then(|name| {
            let definition =
                resolved_name_definition(&model, name, ImportAliasResolution::ResolveAliases)?;
            Some((name, definition))
        })
    } else {
        None
    };
    if let Some((_, definition)) = named
        && matches!(
            definition.kind(db),
            ty_python_core::definition::DefinitionKind::Function(_)
        )
        && changed_module_binding(db, &model, &call.func, definition)
    {
        return true;
    }
    if let Some(declarations) = declarations {
        if call.arguments.args.iter().any(Expr::is_starred_expr)
            || call
                .arguments
                .keywords
                .iter()
                .any(|keyword| keyword.arg.is_none())
        {
            return true;
        }
        return named.is_none_or(|(_, definition)| {
            declarations
                .call_shapes(db)
                .binary_search(&definition)
                .is_err()
                || declarations
                    .program_files(db)
                    .iter()
                    .any(|&file| function_layout_writes(db, file).contains(&definition))
        });
    }
    let Some(callee) = *callee else {
        return local_calls;
    };
    if matches!(callee, Type::FunctionLiteral(_))
        && let Some(ty_python_semantic::types::TypeDefinition::Function(definition)) =
            callee.definition(db, &model.program_environment())
        && (definition.file(db) == file.file(db) || checks == FileChecks::NamedFunctionCalls)
        && let ty_python_core::definition::DefinitionKind::Function(function) = definition.kind(db)
    {
        if checks == FileChecks::NamedFunctionCalls {
            // Dynamic methods retain their Python call semantics. A direct name still
            // resolves to its annotated source declaration, including across an import.
            let owner = definition.file(db);
            if !call.func.is_name_expr() || owner.path(db).is_vendored_path() {
                return true;
            }
            let source =
                ruff_db::parsed::parsed_module(db, db.program_file(owner).python_file(db)).load(db);
            return !function
                .node(&source)
                .parameters
                .iter()
                .any(|p| p.annotation().is_some());
        }
        let function = function.node(&parsed);
        if checks == FileChecks::FunctionBodyCalls {
            // A Python entry binds dynamic calls at runtime. Preserve the contracts
            // typed lowering checks in first-party function bodies before a fallback.
            let in_body = nodes.ancestors().any(|node| {
                matches!(node,
                AnyNodeRef::StmtFunctionDef(caller)
                    if caller.body.iter().any(|stmt| stmt.range().contains_range(call.range())))
            });
            return !(in_body && function.parameters.iter().any(|p| p.annotation().is_some()));
        }
        if rule == "too-many-positional-arguments"
            && call.arguments.args.iter().any(|arg| arg.range() == range)
        {
            let index = ty_python_core::semantic_index(db, file);
            if let Some(scope) = untyped_generator_local(index, function)
                && index.try_expression_scope_id(call.func.as_ref()) == Some(scope)
            {
                return true;
            }
        }
    }
    if local_calls {
        return true;
    }
    let uses_runtime_provider = |ty: Type<'_>| {
        ty.definition(db, &model.program_environment())
            .and_then(|definition| definition.definition())
            .is_some_and(|definition| definition.file(db).path(db).is_vendored_path())
    };
    match callee {
        Type::Union(union) => union
            .elements(db)
            .iter()
            .copied()
            .all(uses_runtime_provider),
        ty => uses_runtime_provider(ty),
    }
}

fn resolves_to_stdlib_function(
    model: &SemanticModel<'_>,
    expression: &Expr,
    owner: &str,
    name: &str,
) -> bool {
    expression
        .inferred_type(model)
        .is_some_and(|ty| is_stdlib_function_type(model, ty, owner, name))
}

fn is_stdlib_function_type<'db>(
    model: &SemanticModel<'db>,
    ty: ty_python_semantic::types::Type<'db>,
    owner: &str,
    name: &str,
) -> bool {
    select_stdlib_function(model, ty, owner, |f| {
        (f.name.as_str() == name).then_some(())
    })
    .is_some()
}

fn select_stdlib_function<'db, T>(
    model: &SemanticModel<'db>,
    ty: ty_python_semantic::types::Type<'db>,
    owner: &str,
    select: impl FnOnce(&ruff_python_ast::StmtFunctionDef) -> Option<T>,
) -> Option<T> {
    use ty_python_core::definition::DefinitionKind;
    use ty_python_semantic::types::{Type, TypeDefinition};
    let db = model.db();
    if !matches!(ty, Type::FunctionLiteral(_)) {
        return None;
    }
    let TypeDefinition::Function(def) = ty.definition(db, &model.program_environment())? else {
        return None;
    };
    let file = def.file(db);
    if !file.path(db).is_vendored_path() {
        return None;
    }
    let DefinitionKind::Function(function) = def.kind(db) else {
        return None;
    };
    let parsed = ruff_db::parsed::parsed_module(db, def.python_file(db)).load(db);
    (model.resolve_module(Some(owner), 0)?.file(db) == Some(file))
        .then(|| select(function.node(&parsed)))?
}

/// An unannotated local function in a generator binds its arguments when iteration reaches the call.
fn untyped_generator_local(
    index: &ty_python_core::SemanticIndex,
    function: &ruff_python_ast::StmtFunctionDef,
) -> Option<ty_python_core::FileScopeId> {
    if !function.decorator_list.is_empty()
        || function.type_params.is_some()
        || function.returns.is_some()
        || function.parameters.iter().any(|p| p.annotation().is_some())
    {
        return None;
    }
    let local =
        index.try_node_scope(ty_python_core::scope::NodeWithScopeRef::Function(function))?;
    index
        .scope(local)
        .parent()
        .filter(|scope| scope.is_generator_function(index))
}

/// A context manager wraps a suspended generator. Its preserved annotation
/// does not describe the generator object constructed by the raw call.
fn contextmanager_annotation(db: &dyn Db, file: File, range: TextRange) -> bool {
    use ruff_python_ast::{AnyNodeRef, find_node::covering_node};
    use ty_python_core::scope::NodeWithScopeRef;
    let program = db.program_file(file);
    let parsed = ruff_db::parsed::parsed_module(db, program.python_file(db)).load(db);
    let root = AnyNodeRef::from(parsed.syntax());
    if !root.range().contains_range(range) {
        return false;
    }
    let nodes = covering_node(root, range);
    let Some(function) = nodes.ancestors().find_map(|node| match node {
        AnyNodeRef::StmtFunctionDef(f) => Some(f),
        _ => None,
    }) else {
        return false;
    };
    if function.is_async
        || !function
            .returns
            .as_deref()
            .is_some_and(|a| a.range() == range)
    {
        return false;
    }
    let Some(decorator) = function.decorator_list.last() else {
        return false;
    };
    let index = ty_python_core::semantic_index(db, program);
    index
        .node_scope(NodeWithScopeRef::Function(function))
        .is_generator_function(index)
        && resolves_to_stdlib_function(
            &SemanticModel::new(db, program),
            &decorator.expression,
            "contextlib",
            "contextmanager",
        )
}

/// ty 0.0.14 counts functools.Placeholder as occupied and can leave bound
/// tuple fields open. Imre has already checked the exact remaining signature.
/// The zero-argument constructor also has a native runtime TypeError. Match
/// only the diagnosed invocation; unrelated binding errors remain diagnostics.
fn native_partial_call<'db>(
    model: &SemanticModel<'db>,
    call: &ExprCall,
    callee: ty_python_semantic::types::Type<'db>,
    range: TextRange,
    rule: &str,
) -> bool {
    use ty_python_semantic::types::{KnownClass, KnownInstanceType, Type};
    // An excess positional argument can itself be a call. Only its recipient binds it.
    if rule == "too-many-positional-arguments"
        && !call.arguments.args.iter().any(|arg| arg.range() == range)
    {
        return false;
    }
    let db = model.db();
    let is_partial = |ty| {
        matches!(
            ty,
            Type::KnownInstance(KnownInstanceType::FunctoolsPartial(_))
        )
    };
    // A branch can choose partials with different bound arguments but the same native ABI.
    if is_partial(callee)
        || matches!(callee, Type::Union(union) if union.elements(db).iter().copied().all(is_partial))
    {
        return rule == "too-many-positional-arguments"
            || (rule == "missing-argument" && call.range() == range);
    }
    if !matches!(callee, Type::ClassLiteral(_)) {
        return false;
    }
    let checked_constructor = match rule {
        "missing-argument" => call.arguments.args.is_empty() && call.range() == range,
        "too-many-positional-arguments" => call
            .arguments
            .args
            .first()
            .and_then(|target| target.inferred_type(model))
            .is_some_and(is_partial),
        _ => false,
    };
    let env = model.program_environment();
    checked_constructor
        && callee.is_assignable_to(
            db,
            &env,
            KnownClass::FunctoolsPartial.to_subclass_of(db, &env),
        )
}

#[cfg(test)]
thread_local! {
    static FILE_CHECKS: std::cell::RefCell<Option<Vec<String>>> = const { std::cell::RefCell::new(None) };
}

impl Session {
    fn update_source(&mut self, fresh: &Session, index: usize, path: &str) -> Result<(), String> {
        let source = ruff_db::source::source_text(&fresh.db, fresh.files[index]);
        let file = self.files[index];
        self.db
            .system
            .fs()
            .write_file(path, source.as_str())
            .map_err(|error| error.to_string())?;
        // The validated source, including an equal-size edit, is the authoritative Salsa input.
        file.set_source_text_override(&mut self.db).to(Some(source));
        Ok(())
    }
}

enum DiagnosticSession {
    Native(CachedSession),
    Registered(Session),
}

struct CachedSession {
    session: Session,
    inputs: crate::SourceInputs,
}

impl CachedSession {
    fn new(session: Session, inputs: &crate::SourceInputs) -> Self {
        Self {
            session,
            inputs: inputs.clone(),
        }
    }

    // A changed search root, import miss or file identity can change name resolution.
    fn same_files(&self, fresh: &Session, inputs: &crate::SourceInputs) -> bool {
        self.session.root == fresh.root
            && self.session.extension_roots == fresh.extension_roots
            && self.inputs.missing == inputs.missing
            && self.inputs.declaration_files == inputs.declaration_files
            && self.inputs.files.len() == inputs.files.len()
            && self
                .inputs
                .files
                .iter()
                .zip(&inputs.files)
                .all(|(old, new)| old.0 == new.0 && old.1 == new.1)
    }

    fn update(&mut self, fresh: &Session, inputs: &crate::SourceInputs) -> Result<(), String> {
        self.session.explicit_check = fresh.explicit_check;
        self.session.tuple_spreads.clone_from(&fresh.tuple_spreads);
        self.session.copy_profile_exclusions_from(fresh);
        for (index, (old, new)) in self.inputs.files.iter_mut().zip(&inputs.files).enumerate() {
            if old.2 == new.2 {
                continue;
            }
            let path = new.0.to_str().ok_or("module paths must be valid UTF-8")?;
            self.session.update_source(fresh, index, path)?;
            old.2.clone_from(&new.2);
        }
        Ok(())
    }
}

#[derive(Default)]
pub(crate) struct AnalysisCache {
    closed_diagnostics: Option<CachedSession>,
    diagnostics: Option<DiagnosticSession>,
    hints: Option<CachedSession>,
}

impl AnalysisCache {
    pub(crate) fn restore_hints(
        &mut self,
        graph: &mut crate::modules::SourceGraph,
    ) -> Result<(), String> {
        if let Some(mut hints) = self.hints.take()
            && hints.same_files(&graph.session, &graph.inputs)
        {
            hints.update(&graph.session, &graph.inputs)?;
            // Imre stored statement indices while resolving the fresh source graph.
            // Lower the identical normalized sources using the ASTs owned by this ty database.
            for (id, module) in graph.modules.iter_mut().enumerate() {
                let file = hints.session.files[id];
                module.parsed.replace(hints.session.parsed(file));
                hints.session.set_folded(id, module.parsed.folded_module());
            }
            graph.session = hints.session.clone();
            self.hints = Some(hints);
        }
        Ok(())
    }

    pub(crate) fn retain_hints(
        &mut self,
        graph: &crate::modules::SourceGraph,
        lowering_succeeded: bool,
    ) {
        if graph.session.hint_reads.take() != 0 {
            self.hints
                .get_or_insert_with(|| CachedSession::new(graph.session.clone(), &graph.inputs));
        } else if lowering_succeeded {
            // An error can stop lowering before the program reaches its first hint.
            self.hints = None;
        }
    }

    /// A registered program can select different imports from the fixed checker's graph.
    /// Reuse the ordinary diagnostic slot only for a previously registered selection.
    fn restore_selected_diagnostics(&mut self, fresh: &mut Session) -> Result<(), String> {
        if let Some(DiagnosticSession::Registered(mut prior)) = self.diagnostics.take()
            && prior.root == fresh.root
            && prior.extension_roots == fresh.extension_roots
            && prior.sdk_interfaces == fresh.sdk_interfaces
            && prior.files.len() == fresh.files.len()
            && prior
                .files
                .iter()
                .zip(&fresh.files)
                .all(|(a, b)| a.path(&prior.db) == b.path(&fresh.db))
        {
            for index in 0..fresh.files.len() {
                if ruff_db::source::source_text(&prior.db, prior.files[index]).as_str()
                    != ruff_db::source::source_text(&fresh.db, fresh.files[index]).as_str()
                {
                    let path = fresh.files[index].path(&fresh.db).as_str();
                    prior.update_source(fresh, index, path)?;
                }
            }
            prior.copy_profile_exclusions_from(fresh);
            *fresh = prior;
        } else {
            fresh.set_closed_program_rules();
        }
        self.diagnostics = Some(DiagnosticSession::Registered(fresh.clone()));
        Ok(())
    }

    fn fixed_session(
        &mut self,
        fresh: &mut Session,
        inputs: &crate::SourceInputs,
    ) -> Result<&Session, String> {
        if let Some(DiagnosticSession::Native(cached)) = &mut self.diagnostics
            && cached.same_files(fresh, inputs)
        {
            cached.update(fresh, inputs)?;
        } else {
            // Preserve the quiet database if lowering used its type hints.
            let session = if self.hints.is_some() {
                let mut copy = fresh.diagnostic_copy()?;
                copy.set_fixed_rules();
                copy
            } else {
                fresh.set_fixed_rules();
                fresh.clone()
            };
            self.diagnostics = Some(DiagnosticSession::Native(CachedSession::new(
                session, inputs,
            )));
        }
        let Some(DiagnosticSession::Native(cached)) = &self.diagnostics else {
            unreachable!()
        };
        Ok(&cached.session)
    }
}

const MAX_WITH_DEPTH: usize = 96;
const MAX_MATCH_FLOW_WORK: usize = 8 * 1024 * 1024;

// A loop transfer retains one semantic-index snapshot until its loop closes.
const MAX_LOOP_FLOW_WORK: usize = 64 * 1024 * 1024;

#[derive(Default)]
struct LoopTransfers {
    count: usize,
    last: TextSize,
}

impl<'a> Visitor<'a> for LoopTransfers {
    fn visit_stmt(&mut self, stmt: &'a Stmt) {
        match stmt {
            Stmt::Break(_) | Stmt::Continue(_) => {
                self.count += 1;
                self.last = self.last.max(stmt.end());
            }
            // A transfer in a nested loop's else belongs to the outer loop.
            Stmt::For(node) => self.visit_body(&node.orelse),
            Stmt::While(node) => self.visit_body(&node.orelse),
            Stmt::FunctionDef(_) | Stmt::ClassDef(_) => {}
            _ => walk_stmt(self, stmt),
        }
    }

    fn visit_expr(&mut self, _expr: &'a Expr) {}
}

/// Check code-scope restrictions shared by typed and object compilation.
pub(crate) fn check_scope_syntax(
    source: &str,
    module: &ruff_python_ast::ModModule,
    bindings: Option<&mut std::collections::BTreeSet<String>>,
) -> Result<(), String> {
    if let Some(range) = imre_ast::check_import_scopes(&module.body, bindings) {
        return Err(crate::frontend::diagnostic_message(
            source,
            &range,
            "SyntaxError: import * only allowed at module level",
        ));
    }
    if let Some(error) = imre_ast::async_generators::check(module.into(), source.contains(":=")) {
        return Err(crate::frontend::diagnostic_message(
            source,
            &error.range,
            &format!("SyntaxError: {}", error.message),
        ));
    }
    Ok(())
}

struct SuiteLimits<'t> {
    tokens: &'t Tokens,
    scope_start: TextSize,
    active_managers: usize,
    error: Option<String>,
}

impl SuiteLimits<'_> {
    fn exceeds_flow_work(&self, end: TextSize, exits: usize, budget: usize) -> bool {
        exits > 1
            && self
                .tokens
                .in_range(TextRange::new(self.scope_start, end))
                .len()
                > budget / exits
    }
}

impl<'a> Visitor<'a> for SuiteLimits<'_> {
    fn visit_stmt(&mut self, stmt: &'a Stmt) {
        if self.error.is_some() {
            return;
        }
        // ty saves a copy of the current scope's flow state for each case.
        // Tokens through the last case conservatively bound prior places,
        // including bindings introduced inside the match.
        if let Stmt::Match(node) = stmt
            && self.exceeds_flow_work(node.end(), node.cases.len(), MAX_MATCH_FLOW_WORK)
        {
            self.error = Some("Imre: match statement exceeds the flow analysis limit".into());
            return;
        }
        let loop_body = match stmt {
            Stmt::For(node) => Some(&node.body),
            Stmt::While(node) => Some(&node.body),
            _ => None,
        };
        if let Some(body) = loop_body {
            let mut transfers = LoopTransfers::default();
            transfers.visit_body(body);
            if self.exceeds_flow_work(transfers.last, transfers.count, MAX_LOOP_FLOW_WORK) {
                self.error = Some("Imre: loop transfers exceed the flow analysis limit".into());
                return;
            }
        }
        let outer = self.scope_start;
        if matches!(stmt, Stmt::FunctionDef(_) | Stmt::ClassDef(_)) {
            self.scope_start = stmt.start();
        }
        if let Stmt::With(scope) = stmt {
            // Each manager contributes a protected scope, including managers
            // that share one statement.
            self.active_managers += scope.items.len();
            if self.active_managers > MAX_WITH_DEPTH {
                self.error = Some(format!(
                    "Imre: context manager nesting exceeds {MAX_WITH_DEPTH} levels"
                ));
            } else {
                self.visit_body(&scope.body);
            }
            self.active_managers -= scope.items.len();
        } else {
            walk_stmt(self, stmt);
        }
        self.scope_start = outer;
    }

    fn visit_expr(&mut self, _expr: &'a Expr) {}
}

/// Ruff indexes the AST recursively as soon as the database parses a module.
/// Bound the depth before that happens, including chains with no parentheses.
pub(crate) fn check_source_complexity(source: &str) -> Result<(), &'static str> {
    const LIMIT: usize = 96;
    if source.len() < LIMIT {
        return Ok(());
    }

    #[derive(Default)]
    struct Group {
        operators: usize,
        primary_depth: usize,
        longest_primary: usize,
        longest_item: usize,
        enclosing_operators: usize,
        longest_boolean_operand: usize,
        boolean_operators: usize,
        open_lambda_parameters: usize,
        // Replacement fields are siblings in an f-string or template string.
        interpolated_string: bool,
        // Commas in a comprehension target belong to one assignment target.
        keep_commas: bool,
    }

    impl Group {
        fn operand_depth(&self) -> usize {
            self.operators + self.longest_primary.max(self.primary_depth)
        }

        fn depth(&self) -> usize {
            let operand = self.operand_depth();
            // A Boolean expression has at most an outer "or" and an inner "and".
            // Ruff stores the operands of each operator as siblings.
            let boolean = if self.boolean_operators == 0 {
                operand
            } else {
                2 + self.longest_boolean_operand.max(operand)
            };
            // ty tracks a flow branch at each short circuit, even for a flat AST.
            self.longest_item
                .max(self.enclosing_operators + boolean)
                .max(self.boolean_operators)
        }

        fn next_item(&mut self) {
            self.longest_item = self.depth();
            self.enclosing_operators = 0;
            self.longest_boolean_operand = 0;
            self.boolean_operators = 0;
            self.operators = 0;
            self.primary_depth = 0;
            self.longest_primary = 0;
        }
    }

    use TokenKind::*;
    let mut lexer = lex(source, Mode::Module);
    let mut parents = Vec::new();
    let mut group = Group::default();
    let mut indents = Vec::new();
    let mut elif_depth = 0;
    let mut statement_start = true;
    loop {
        let token = lexer.next_token();
        if statement_start
            && !matches!(
                token,
                Indent | Dedent | Newline | Comment | NonLogicalNewline
            )
        {
            // Each elif adds a nested false branch. Its suite inherits that
            // depth, while a new statement starts a fresh chain at this indent.
            match token {
                Elif => elif_depth += 1,
                Else => {}
                _ => elif_depth = indents.last().copied().unwrap_or(0),
            }
            statement_start = false;
        }
        match token {
            EndOfFile => return Ok(()),
            Indent => indents.push(elif_depth),
            Dedent => elif_depth = indents.pop().unwrap_or(0),
            Newline | Semi if parents.is_empty() => {
                group = Group::default();
                statement_start = token == Newline;
            }
            Lpar | Lsqb | Lbrace | FStringStart | TStringStart => {
                if token == Lbrace && group.interpolated_string {
                    group.next_item();
                }
                group.primary_depth += 1;
                parents.push(std::mem::take(&mut group));
                group.interpolated_string = matches!(token, FStringStart | TStringStart);
            }
            Rpar | Rsqb | Rbrace | FStringEnd | TStringEnd => {
                if let Some(mut parent) = parents.pop() {
                    parent.primary_depth = parent.primary_depth.max(1 + group.depth());
                    group = parent;
                }
            }
            Comma if !group.keep_commas && group.open_lambda_parameters == 0 => group.next_item(),
            And | Or => {
                let depth = group.operand_depth();
                group.longest_boolean_operand = group.longest_boolean_operand.max(depth);
                group.boolean_operators += 1;
                group.operators = 0;
                group.primary_depth = 0;
                group.longest_primary = 0;
            }
            Dot => group.primary_depth += 1,
            kind if kind.as_binary_operator().is_some() => {
                // In f() + g(), the calls are siblings. Count every operator on
                // the expression spine and the deepest of its primary operands.
                group.longest_primary = group.longest_primary.max(group.primary_depth);
                group.primary_depth = 0;
                group.operators += 1;
            }
            // These expressions can enclose Boolean operands across the entire item.
            Lambda => {
                group.open_lambda_parameters += 1;
                group.enclosing_operators += 1;
            }
            Colon if group.open_lambda_parameters > 0 => {
                group.open_lambda_parameters -= 1;
                group.operators += 1;
            }
            For => {
                group.keep_commas = true;
                group.enclosing_operators += 1;
            }
            If | Else | Yield | ColonEqual => group.enclosing_operators += 1,
            Identifier | Int | Float | Complex | String | True | False | None | Ellipsis
            | FStringMiddle | TStringMiddle | Comment | NonLogicalNewline => continue,
            _ => group.operators += 1,
        }
        if indents.len() + elif_depth + parents.len() + group.depth() > LIMIT {
            return Err("Imre: source exceeds the syntax complexity limit");
        }
    }
}

/// ty retains a snapshot of the scope's flow state for every handler in a try.
fn check_handler_count(tokens: &Tokens) -> Result<(), &'static str> {
    let mut outer = Vec::new();
    let mut handlers = 0;
    for token in tokens {
        match token.kind() {
            TokenKind::Indent => outer.push(std::mem::take(&mut handlers)),
            TokenKind::Dedent => handlers = outer.pop().unwrap_or_default(),
            TokenKind::Try => handlers = 0,
            TokenKind::Except => {
                handlers += 1;
                if handlers > 96 {
                    return Err("Imre: try statement exceeds the exception handler limit");
                }
            }
            _ => {}
        }
    }
    Ok(())
}

/// Apply the file-level restriction on form feeds, including formatted-string replacement fields.
pub(crate) fn check_form_feeds(source: &str, tokens: &Tokens) -> Result<(), String> {
    if !source.contains('\x0c') {
        return Ok(());
    }
    use TokenKind::*;
    let mut statement_start = true;
    let mut formatted_strings = 0;
    for token in tokens {
        match token.kind() {
            Newline => {
                statement_start = true;
                continue;
            }
            NonLogicalNewline => {
                // Replacement expressions in formatted strings also check physical indentation.
                statement_start |= formatted_strings > 0;
                continue;
            }
            Indent | Dedent | Comment | EndOfFile => continue,
            FStringStart | TStringStart => formatted_strings += 1,
            FStringEnd | TStringEnd => formatted_strings -= 1,
            _ => {}
        }
        if statement_start {
            let prefix = &source[..usize::from(token.start())];
            let indentation = prefix.rsplit_once('\n').map_or(prefix, |(_, line)| line);
            if indentation.contains('\x0c') {
                let line = prefix.lines().count();
                return Err(format!(
                    "line {line}: form feeds are unsupported in indentation"
                ));
            }
            statement_start = false;
        }
    }
    Ok(())
}

#[salsa::db]
impl salsa::Database for Database {}

#[salsa::db]
trait LiteralSourceDb: Db {
    /// Virtual files keep immutable parser inputs outside the module search path.
    fn virtual_source(&self, key: &str, text: &str) -> File;
}

#[salsa::db]
impl LiteralSourceDb for Database {
    fn virtual_source(&self, key: &str, text: &str) -> File {
        let key = ruff_db::system::SystemVirtualPath::new(key);
        self.files
            .try_virtual_file(key)
            .unwrap_or_else(|| {
                self.system.fs().write_virtual_file(key, text.as_bytes());
                self.files.virtual_file(self, key)
            })
            .file()
    }
}

#[salsa::db]
impl ruff_db::Db for Database {
    fn vendored(&self) -> &VendoredFileSystem {
        &self.vendored
    }

    fn system(&self) -> &dyn System {
        &self.system
    }

    fn files(&self) -> &Files {
        &self.files
    }
}

#[salsa::db]
impl ty_module_resolver::Db for Database {}

#[salsa::db]
impl ty_python_core::Db for Database {
    fn should_check_file(&self, file: File) -> bool {
        !file.path(self).is_vendored_path()
    }
}

#[salsa::db]
impl Db for Database {
    fn check_file(&self, file: File) -> Vec<Diagnostic> {
        check_file_unwrap(self, self.program_file(file))
    }

    fn program_file(&self, file: File) -> ProgramFile<'_> {
        Program::from_settings(self, &self.settings).program_file(self, file)
    }

    /// ty only reads this as pytest's conftest cutoff. Keep the previous pin's
    /// cutoff: the shortest first-party search root containing the file. A file
    /// outside every root is its own cutoff, so no conftest is collected for it.
    fn project_root(&self, file: File) -> &SystemPath {
        let path = file.path(self).as_system_path();
        path.and_then(|path| {
            self.settings
                .search_paths
                .first_party_roots()
                .filter(|root| path.starts_with(*root))
                .min_by_key(|root| root.components().count())
        })
        .or(path)
        .unwrap_or(SystemPath::new("/"))
    }

    fn python_version_with_source(&self, _file: File) -> &PythonVersionWithSource {
        &self.settings.python_version
    }

    fn rule_selection(&self, _file: File) -> &RuleSelection {
        DiagnosticRules::get(self).rules(self)
    }

    fn lint_registry(&self) -> &LintRegistry {
        default_lint_registry()
    }

    fn analysis_settings(&self, _file: File) -> &AnalysisSettings {
        &self.analysis
    }

    fn dependency_metadata(&self, _file: File) -> Option<&DependencyMetadata> {
        None
    }

    fn verbose(&self) -> bool {
        false
    }

    fn is_open_file(&self, _file: File) -> bool {
        false
    }

    fn dyn_clone(&self) -> Box<dyn Db> {
        Box::new(self.clone())
    }
}

#[cfg(test)]
mod diagnostic_mode_tests {
    use super::*;

    #[test]
    fn deferred_global_checks_physical_reads_and_refreshes_after_edits() {
        let root = Path::new("/project");
        let mut session = Session::new(root, &[]).unwrap();
        let source = "def read():\n    left\n    right\nleft = 1\nright = 2\n";
        let path = root.join("main.py");
        let parsed = session.add(&path, source, crate::SourceKind::File).unwrap();
        let body = &parsed.suite()[0].as_function_def_stmt().unwrap().body;
        let left = body[0].as_expr_stmt().unwrap().value.as_ref();
        let right = body[1].as_expr_stmt().unwrap().value.as_ref();
        let reads = session.operand_types(0);
        assert!(reads.reads_deferred_global(left));
        assert!(reads.reads_deferred_global(right));

        let mut forwarded = left.as_name_expr().unwrap().clone();
        forwarded.id = right.as_name_expr().unwrap().id.clone();
        assert!(!reads.reads_deferred_global(&Expr::Name(forwarded)));

        session
            .write_file(path.to_str().unwrap(), &source.replace("left = 1\n", ""))
            .unwrap();
        let reads = session.operand_types(0);
        assert!(!reads.reads_deferred_global(left));
        assert!(reads.reads_deferred_global(right));
    }

    #[test]
    fn adding_a_package_child_refreshes_an_earlier_import_lookup() {
        let root = Path::new("/project");
        let mut session = Session::new(root, &[]).unwrap();
        session
            .add(
                &root.join("pkg/__init__.py"),
                "from .child import value\n",
                crate::SourceKind::File,
            )
            .unwrap();
        let missing = session.check_scopes(None, &[]).unwrap_err();
        assert!(missing.contains("import-not-found"), "{missing}");
        session
            .add(
                &root.join("pkg/child.py"),
                "value = 37\n",
                crate::SourceKind::File,
            )
            .unwrap();
        session.check_scopes(None, &[]).unwrap();
    }

    #[test]
    fn named_calls_check_imported_functions_and_leave_method_dispatch_to_the_provider() {
        let root = Path::new("/project");
        let mut session = Session::new(root, &[]).unwrap();
        session
            .add(
                &root.join("scores.py"),
                "def take(n: int) -> int: return n\n",
                crate::SourceKind::File,
            )
            .unwrap();
        session
            .add(
                &root.join("main.py"),
                concat!(
                    "from scores import take\n",
                    "class Receiver:\n    def method(self, n: int) -> int: return n\n",
                    "Receiver().method('object')\ntake('x')\n",
                ),
                crate::SourceKind::File,
            )
            .unwrap();
        session.set_closed_program_rules();
        let errors = session
            .check_fallback_contracts(
                None,
                &[],
                FallbackCalls::NamedFunctions,
                (0..session.files.len()).map(|id| (id, id)),
                None,
                None,
            )
            .unwrap_err();
        assert_eq!(
            errors.matches("error[invalid-argument-type]").count(),
            1,
            "{errors}"
        );
        assert!(errors.contains("function `take`"), "{errors}");
    }

    #[test]
    fn data_module_skips_only_fallback_contracts() {
        let root = Path::new("/project");
        let mut session = Session::new(root, &[]).unwrap();
        session
            .add(
                &root.join("main.py"),
                "from missing_dependency import value\n",
                crate::SourceKind::File,
            )
            .unwrap();
        FILE_CHECKS.with_borrow_mut(|checks| *checks = Some(Vec::new()));
        session.set_closed_program_rules();
        session
            .check_fallback_contracts(
                None,
                &[vec![]],
                FallbackCalls::All,
                (0..session.files.len()).map(|id| (id, id)),
                None,
                None,
            )
            .unwrap();
        let visits = FILE_CHECKS.with_borrow_mut(Option::take).unwrap();
        assert!(visits.is_empty());
        assert!(
            session
                .check_scopes(None, &[])
                .unwrap_err()
                .contains("missing_dependency")
        );
    }

    #[test]
    fn a_proved_builtin_import_keeps_the_adjacent_ty_error() {
        let root = Path::new("/project");
        let mut session = Session::new(root, &[]).unwrap();
        session
            .add(
                &root.join("main.py"),
                "import _opcode, missing_peer\n",
                crate::SourceKind::File,
            )
            .unwrap();
        let builtin = TextRange::new(7.into(), 14.into());
        let peer = TextRange::new(16.into(), 28.into());
        let proof = CheckedDiagnostic::BuiltinImport;
        let without_proofs = session.check_scopes(None, &[]).unwrap_err();
        let adjacent = session
            .check_scopes(None, &[vec![proof(builtin)]])
            .unwrap_err();
        let builtin_only = session
            .check_scopes(None, &[vec![proof(peer)]])
            .unwrap_err();
        assert_ne!(adjacent, builtin_only);
        assert_ne!(without_proofs, adjacent);
        session
            .check_scopes(None, &[vec![proof(builtin), proof(peer)]])
            .unwrap();
        // Even a range enclosing both aliases cannot justify either import.
        assert_eq!(
            session
                .check_scopes(None, &[vec![proof(builtin.cover(peer))]])
                .unwrap_err(),
            without_proofs,
        );
    }

    #[test]
    fn enabling_diagnostics_invalidates_quiet_checks() {
        let root = Path::new("/project");
        let mut session = Session::new(root, &[]).unwrap();
        session
            .add(
                &root.join("main.py"),
                "def f(x: int) -> None:\n    x()\n",
                crate::SourceKind::File,
            )
            .unwrap();
        let file = session.files[0];
        assert!(
            !session
                .db
                .check_file(file)
                .iter()
                .any(|d| d.severity() >= Severity::Error)
        );
        let message = session.check_scopes(None, &[]).unwrap_err();
        assert!(message.contains("not callable"), "{message}");
        // Entry profiles can skip a scope without changing its source or Salsa revision.
        let whole = TextRange::new(0.into(), 40.into());
        assert!(
            session
                .fixed_errors(0..session.files.len(), Some(&[vec![whole]]), &[])
                .is_ok()
        );
        assert_eq!(
            session
                .fixed_errors(0..session.files.len(), None, &[])
                .unwrap_err(),
            message
        );
    }
}
