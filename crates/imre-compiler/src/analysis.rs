//! Hosts ty's real semantic analysis and Ruff's cached parser over one source snapshot.

mod bindings;
#[cfg(test)]
mod closed_program_tests;
mod correlated_calls;
mod exact_calls;
#[cfg(test)]
mod incremental_tests;
mod inferred_shapes;
mod name_collisions;
mod name_lookup;
mod scalar_contracts;
mod stores;
mod tuple_displays;

use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::frontend::phase::{self, render};
pub(crate) use bindings::ModuleMember;
pub(crate) use name_lookup::{NameLookup, is_builtin_name};
use ruff_db::diagnostic::{
    Annotation, Diagnostic, DiagnosticId, DisplayDiagnosticConfig, DummyFileResolver, Severity,
    Span,
};
use ruff_db::files::{File, Files, system_path_to_file};
use ruff_db::parsed::ParsedModuleRef;
use ruff_db::system::{InMemorySystem, MemoryFileSystem, System, SystemPath, SystemPathBuf};
use ruff_db::vendored::VendoredFileSystem;
use ruff_python_ast::token::{TokenKind, Tokens};
use ruff_python_ast::visitor::{Visitor, walk_stmt};
use ruff_python_ast::{AstNode, Expr, ExprCall, Stmt};
use ruff_python_parser::{Mode, lexer::lex};
use ruff_text_size::{Ranged, TextRange, TextSize};
use salsa::Setter;
use scalar_contracts::type_declaration;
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

#[salsa::input(singleton)]
struct ProgramConfig {
    settings: ProgramSettings,
}

// Reuse the resolver environment and file identity across expression lookups.
// Source edits invalidate the parsed module and semantic index separately.
#[salsa::tracked(returns(copy))]
fn program_file(db: &dyn Db, file: File) -> ProgramFile<'_> {
    Program::from_settings(db, ProgramConfig::get(db).settings(db)).program_file(db, file)
}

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
    files: Arc<Files>,
    system: InMemorySystem,
    vendored: VendoredFileSystem,
    analysis: Arc<AnalysisSettings>,
}

/// Which comprehension scopes can supply expressions to this function.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum EagerDisplays {
    Excluded,
    Allowed,
    Required,
}

pub(crate) enum AnnotationClass {
    Builtin(Option<crate::ir::Type>),
    Linked(usize, TextRange),
    Declaration { location: String },
}

/// A project database shared by ty's checks and Ruff's cached parser.
#[derive(Clone)]
pub(crate) struct Session {
    db: Database,
    files: Vec<File>,
    /// Physical annotation providers with no runtime module or executable body.
    declarations: Vec<File>,
    tuple_spreads: Vec<HashMap<TextSize, usize>>,
    rules: Arc<RuleSelection>,
    pub(crate) root: PathBuf,
    extension_roots: Vec<PathBuf>,
    hint_reads: Cell<usize>,
    limited_hints_at: Cell<Option<salsa::Revision>>,
}

/// The value at a read with one reaching store.
pub(crate) enum StoredValue<'a> {
    Parameter,
    Expression(Expr<'a>),
    IterationItem(Expr<'a>),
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
            } else {
                session.set_closed_program_rules();
            }
            None
        };
        let diagnostics = owner.as_deref().unwrap_or(&graph.session);
        diagnostics.prepare_field_dependencies(graph);
        Ok(Self {
            skipped,
            overloads,
            owner,
        })
    }

    pub(crate) fn fixed_errors(&self, graph: &crate::modules::SourceGraph) -> Result<(), String> {
        self.owner(graph).fixed_errors(
            0..graph.modules.len(),
            self.skipped.as_deref(),
            &self.overloads,
        )
    }

    pub(crate) fn owner<'a>(&'a self, graph: &'a crate::modules::SourceGraph) -> &'a Session {
        self.owner.as_deref().unwrap_or(&graph.session)
    }

    pub(crate) fn check_source(
        &self,
        graph: &crate::modules::SourceGraph,
        native: Option<&crate::frontend::phase::Report>,
    ) -> Result<(), String> {
        let owner = self.owner(graph);
        let roots =
            owner.closed_file_roots(&graph.modules, self.skipped.as_deref(), &self.overloads);
        owner.closed_program_errors(&roots, native)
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
    original: Option<(usize, &'a Path)>,
    skipped: &'a [TextRange],
    overloads: &'a [CheckedDiagnostic],
}

#[derive(Clone, Copy)]
pub(crate) struct OperandTypes<'a> {
    session: &'a Session,
    module: usize,
}

#[derive(Clone, Copy)]
enum ScalarMatch {
    Assignable,
    Exact,
}

impl<'session> OperandTypes<'session> {
    pub(crate) fn parsed(self) -> ParsedModuleRef {
        self.session.parsed(self.session.files[self.module])
    }

    pub(crate) fn scalar_type(self, operand: Expr<'_>) -> Option<crate::ir::Type> {
        self.checked_scalar(operand, ScalarMatch::Assignable)
    }

    /// Comprehension and deferred scopes can share their initializer's native
    /// checker. Only an actual module operand can witness an unconditional call.
    pub(crate) fn unconditional_module_call(self, call: ExprCall<'_>) -> bool {
        self.original_operand(&self.parsed(), call.into())
            .is_some_and(|(_, scope, _)| {
                scope.is_global()
                    && self
                        .session
                        .unconditional_operand(self.module, scope, None, call.range())
            })
    }

    /// A read of the original formal on the regular function's unconditional path.
    pub(crate) fn unconditional_parameter(self, operand: Expr<'_>) -> Option<TextRange> {
        let parsed = self.parsed();
        let (original, scope, file) = self.original_operand(&parsed, operand)?;
        let index = ty_python_core::semantic_index(&self.session.db, file);
        let function = index.scope(scope).node().as_function()?.node(&parsed);
        let parameter =
            self.session
                .parameter_read(self.session.files[self.module], &parsed, &original)?;
        (function.parameters().range().contains_range(parameter)
            && self
                .session
                .unconditional_function_operand(self.module, function, operand.range()))
        .then_some(parameter)
    }

    /// A saved name or tuple member can still select one exact function.
    /// A shared callable layout alone does not identify a source declaration.
    pub(crate) fn function_declaration(
        self,
        operand: Expr<'_>,
    ) -> Option<crate::modules::DefinitionId> {
        self.linked_declaration(operand, |ty| {
            matches!(ty, ty_python_semantic::types::Type::FunctionLiteral(_))
        })
    }

    /// Resolve a class-valued operand to its defining source declaration.
    /// This also handles deferred reads and imported aliases.
    pub(crate) fn class_literal_declaration(
        self,
        operand: Expr<'_>,
    ) -> Option<crate::modules::DefinitionId> {
        self.linked_declaration(operand, |ty| ty.is_class_literal())
    }

    fn linked_declaration(
        self,
        operand: Expr<'_>,
        accepts: impl FnOnce(ty_python_semantic::types::Type<'session>) -> bool,
    ) -> Option<crate::modules::DefinitionId> {
        use ty_python_semantic::types::Type;

        let parsed = self.parsed();
        let (original, _, owner) = self.original_operand(&parsed, operand)?;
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
        let body = parsed.suite();
        let statement = body.partition_point(|stmt| stmt.end() <= name.range().start());
        let declared = match (ty, (body.get(statement)?).classify()) {
            (
                Type::NominalInstance(_) | Type::ClassLiteral(_),
                ruff_python_ast::StmtKind::ClassDef(c),
            ) => &c.name(),
            (Type::FunctionLiteral(_), ruff_python_ast::StmtKind::FunctionDef(f)) => &f.name(),
            _ => return None,
        };
        (declared.range() == name.range())
            .then_some(crate::modules::DefinitionId { module, statement })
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

    /// The shared operand check validates its types at the original locations.
    pub(crate) fn binds_saved_spread(self, call: ExprCall<'_>) -> bool {
        use ty_python_semantic::types::{Type, TypeDefinition};

        let parsed = self.parsed();
        let Some((call, _, file)) = self
            .original_operand(&parsed, call.into())
            .and_then(|(node, scope, file)| Some((node.as_call_expr()?, scope, file)))
        else {
            return false;
        };
        let db = &self.session.db;
        let model = SemanticModel::new(db, file);
        let Some(ty @ (Type::FunctionLiteral(_) | Type::BoundMethod(_))) =
            call.func().inferred_type(&model)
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
        if !function.decorator_list().is_empty() || function.type_params().is_some() {
            return false;
        }
        let bound = matches!(ty, Type::BoundMethod(_));
        // With a full positional prefix only empty ** displays could bind.
        // Ordinary keyword lowering already handles that case.
        if !call.arguments().args().iter().any(Expr::is_starred_expr)
            && call.arguments().args().len() + usize::from(bound) == function.parameters().len()
        {
            return false;
        }
        crate::frontend::fixed_display_call_arguments(call, function.parameters(), bound).is_some()
    }

    /// The untaken continuation needs the exact result of the original call.
    pub(crate) fn stopped_call_result(self, call: ExprCall<'_>) -> Option<crate::ir::Type> {
        self.checked_scalar(call.into(), ScalarMatch::Exact)
    }

    fn checked_scalar(self, operand: Expr<'_>, rule: ScalarMatch) -> Option<crate::ir::Type> {
        let parsed = self.parsed();
        let (original, _, _) = self.original_operand(&parsed, operand)?;
        self.session
            .inferred_scalar_layout(self.module, original, rule)
    }

    fn original_operand<'p>(
        self,
        parsed: &'p ParsedModuleRef,
        operand: Expr<'_>,
    ) -> Option<(Expr<'p>, FileScopeId, ProgramFile<'session>)> {
        use ruff_python_ast::ExprContext;
        let session = self.session;
        let file = session.db.program_file(session.files[self.module]);
        let index = ty_python_core::semantic_index(&session.db, file);
        let original = crate::syntax::source_expression(parsed, operand)?;
        let scope = index.try_expression_scope_id(&original)?;
        if original
            .as_name_expr()
            .is_some_and(|name| name.ctx() != ExprContext::Load)
        {
            return None;
        }
        Some((original, scope, file))
    }
}

impl Session {
    /// A parser option can use the module's binding when its own source scope leaves the name free.
    pub(crate) fn reads_module_binding(&self, module: usize, expression: Expr<'_>) -> bool {
        let Some(name) = expression.as_name_expr() else {
            return false;
        };
        let file = self.db.program_file(self.files[module]);
        let index = ty_python_core::semantic_index(&self.db, file);
        index
            .try_expression_scope_id(&expression)
            .and_then(|scope| index.place_table(scope).symbol_by_name(name.id()))
            .is_some_and(|symbol| {
                !symbol.is_bound() && !symbol.is_declared() && !symbol.is_nonlocal()
            })
    }

    /// Resolve a store in its binding scope. A function's `global` statement
    /// refers to the module's declaration, even when this write has none.
    pub(crate) fn inferred_name_store(&self, module: usize, target: Expr<'_>) -> bool {
        let Some(name) = target.as_name_expr() else {
            return false;
        };
        let index =
            ty_python_core::semantic_index(&self.db, self.db.program_file(self.files[module]));
        let Some(scope) = index.try_expression_scope_id(&target) else {
            return false;
        };
        let Some(symbol) = index.place_table(scope).symbol_by_name(name.id()) else {
            return false;
        };
        if scope.is_global() || symbol.is_global() {
            index
                .place_table(FileScopeId::global())
                .symbol_by_name(name.id())
                .is_some_and(|global| global.is_bound() && !global.is_declared())
        } else {
            self.inferred_local_definitions(module, target).is_some()
        }
    }

    /// Find the definitions of an unannotated function local with multiple writes.
    pub(crate) fn inferred_local_definitions(
        &self,
        module: usize,
        target: Expr<'_>,
    ) -> Option<impl Iterator<Item = ty_python_core::definition::Definition<'_>>> {
        self.inferred_definitions(module, target, false)
    }

    /// Only an undeclared local with one ordinary initializer and subsequent
    /// augmented updates can acquire an accumulator layout this way. The
    /// semantic index distinguishes shadowed names and loop header entries.
    pub(crate) fn accumulator_site(&self, module: usize, target: Expr<'_>) -> Option<u32> {
        use ty_python_core::definition::DefinitionKind;

        let parsed = self.parsed(self.files[module]);
        let update = target.as_name_expr()?.range().start().to_u32();
        let mut first = None;
        let mut updated = false;
        for definition in self.inferred_local_definitions(module, target)? {
            match definition.kind(&self.db) {
                DefinitionKind::LoopHeader(_) => {}
                DefinitionKind::AugmentedAssignment(_) => updated = true,
                DefinitionKind::Assignment(store)
                    if store.unpack().is_none() && first.is_none() =>
                {
                    first = Some(
                        store
                            .target(&parsed)
                            .as_name_expr()?
                            .range()
                            .start()
                            .to_u32(),
                    );
                }
                _ => return None,
            }
        }
        first.filter(|&site| updated && site < update)
    }

    pub(crate) fn assigned_none(&self, module: usize, target: Expr<'_>) -> bool {
        let Some(mut definitions) = self.inferred_local_definitions(module, target) else {
            return false;
        };
        let parsed = self.parsed(self.files[module]);
        definitions.any(|definition| {
            matches!(definition.kind(&self.db), ty_python_core::definition::DefinitionKind::Assignment(store)
                if store.unpack().is_none() && store.value(&parsed).is_none_literal_expr())
        })
    }

    pub(crate) fn assigned_text_list(&self, module: usize, target: Expr<'_>) -> bool {
        let Some(mut definitions) = self.inferred_definitions(module, target, true) else {
            return false;
        };
        let parsed = self.parsed(self.files[module]);
        definitions.any(|definition| {
            matches!(definition.kind(&self.db), ty_python_core::definition::DefinitionKind::Assignment(store)
                if store.unpack().is_none() && self.is_string_list(module, store.value(&parsed)))
        })
    }

    fn inferred_definitions(
        &self,
        module: usize,
        target: Expr<'_>,
        loop_target: bool,
    ) -> Option<impl Iterator<Item = ty_python_core::definition::Definition<'_>>> {
        let name = target.as_name_expr()?;
        let file = self.files[module];
        let index = ty_python_core::semantic_index(&self.db, self.db.program_file(file));
        let scope = index.try_expression_scope_id(&target)?;
        let table = index.place_table(scope);
        let id = table.symbol_id(name.id())?;
        let symbol = table.symbol(id);
        // Only loop targets need mixed line/field storage. Querying arbitrary
        // string assignments would introduce a semantic dependency in callers
        // otherwise reusable across scalar default edits.
        if loop_target
            && !matches!(
                index.try_definition(&self.db, name)?.kind(&self.db),
                ty_python_core::definition::DefinitionKind::For(_)
            )
        {
            return None;
        }
        let eligible = if scope.is_global() {
            loop_target
        } else {
            index.scope(scope).kind() == ty_python_core::scope::ScopeKind::Function
                && symbol.is_local()
        };
        if !eligible || !symbol.is_reassigned() || symbol.is_declared() {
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
        target: Expr<'_>,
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
            let rhs = match definition.kind(&self.db) {
                // The index records a loop's incoming value alongside the statements that write it.
                DefinitionKind::LoopHeader(_) => continue,
                DefinitionKind::Assignment(store) if store.unpack().is_none() => {
                    store.value(&parsed)
                }
                DefinitionKind::For(store) => store.target(&parsed),
                _ => return None,
            };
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
    pub(crate) fn reads_outer_name(&self, module: usize, expression: Expr<'_>) -> bool {
        let file = self.db.program_file(self.files[module]);
        let index = ty_python_core::semantic_index(&self.db, file);
        index
            .try_expression_scope_id(&expression)
            .zip(index.try_expression_use_id(expression))
            .is_some_and(|(scope, use_id)| {
                !index
                    .use_def_map(&self.db, scope)
                    .bindings_at_use(use_id)
                    .any(|binding| binding.binding.definition().is_some())
            })
    }

    /// A plain store can still initialize a name declared by an earlier annotation.
    pub(crate) fn unannotated_module_store(&self, module: usize, target: Expr<'_>) -> bool {
        let file = self.db.program_file(self.files[module]);
        let index = ty_python_core::semantic_index(&self.db, file);
        let Some([definition]) = index.try_definitions(&self.db, target.syntax_node()) else {
            return false;
        };
        !index
            .use_def_map(&self.db, FileScopeId::global())
            .declarations_at_binding(*definition)
            .any(|item| item.declaration.definition().is_some())
    }

    /// A capture needs a stable binding. A flow fact that has already
    /// been proven at the definition site may also follow initialization
    /// with several earlier stores, but never a later rebinding or deletion.
    pub(crate) fn stable_enclosing_binding(
        &self,
        module: usize,
        function: ruff_python_ast::StmtFunctionDef<'_>,
        name: &str,
        initialized: bool,
    ) -> bool {
        use ty_python_core::scope::NodeWithScopeRef;

        let index =
            ty_python_core::semantic_index(&self.db, self.db.program_file(self.files[module]));
        // Rewriting a signature or body invalidates the function's row.
        // Its lexical binding can still be the same. A verbatim name has
        // the original identifier key. Use it only to locate the enclosing
        // scope, never to infer types for rewritten expressions.
        let inner = index
            .try_node_scope(NodeWithScopeRef::Function(function))
            .or_else(|| {
                let name = function.name();
                let key = name.node_index().as_u32()?;
                let parsed = self.parsed(self.files[module]);
                index.scope_ids().find_map(|scope| {
                    let id = scope.file_scope_id(&self.db);
                    let original = index.scope(id).node().as_function()?.node(&parsed);
                    (original.name().node_index().as_u32() == Some(key)
                        && original.range() == function.range()
                        && original.name() == name)
                        .then_some(id)
                })
            });
        let Some(inner) = inner else {
            return false;
        };
        let Some((outer, _)) = index.ancestor_scopes(inner).nth(1) else {
            return false;
        };
        let places = index.place_table(outer);
        let Some(symbol) = places.symbol_id(name) else {
            return false;
        };
        if !places.symbol(symbol).is_local() {
            return false;
        }
        let mut definitions = index
            .use_def_map(&self.db, outer)
            .definitions_with_usage()
            .filter(|(_, def, _)| def.place(&self.db).as_symbol() == Some(symbol))
            .peekable();
        if initialized {
            // Only a direct statement in the parent suite has a source-order
            // cutoff. A loop backedge or a surrounding finally could otherwise
            // write the cell again. Check semantic stores (including imports)
            // and syntax, since del need not introduce a definition.
            let Some(parent) = index.scope(outer).node().as_function() else {
                return false;
            };
            let parsed = self.parsed(self.files[module]);
            let body = &parent.node(&parsed).body();
            let Some(site) = body.iter().position(
                |stmt| matches!(stmt.classify(), ruff_python_ast::StmtKind::FunctionDef(def) if def.range() == function.range()),
            ) else {
                return false;
            };
            let mut written = false;
            let may_delete =
                crate::narrowing::visit_assignments(body.slice(site + 1..), &mut |target, _| {
                    written |= target == name
                });
            if written
                || may_delete
                || definitions.peek().is_none()
                || definitions.any(|(_, def, _)| {
                    def.kind(&self.db).target_range(&parsed).end() > function.start()
                })
            {
                return false;
            }
        } else if definitions.count() != 1 {
            return false;
        }
        !index.scope_ids().any(|scope| {
            let scope = scope.file_scope_id(&self.db);
            index
                .place_table(scope)
                .symbol_by_name(name)
                .is_some_and(|s| s.is_nonlocal() && (initialized || s.is_bound()))
                && index.ancestor_scopes(scope).any(|(id, _)| id == outer)
        })
    }

    /// Visit the ordinary source functions that read one of these module bindings.
    pub(crate) fn module_function_readers(
        &self,
        module: usize,
        names: &std::collections::HashSet<&str>,
        mut accepts: impl FnMut(ruff_python_ast::StmtFunctionDef<'_>) -> bool,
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
        function: ruff_python_ast::StmtFunctionDef<'_>,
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
        function: ruff_python_ast::StmtFunctionDef<'_>,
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
        !function.is_async()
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
    pub(crate) fn has_annotated_display(
        &self,
        module: usize,
        function: Option<ruff_python_ast::StmtFunctionDef<'_>>,
        matches_display: impl Fn(Expr<'_>, Expr<'_>) -> bool,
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
                    if a.value(&parsed).is_some_and(|value| matches_display(a.annotation(&parsed), value)))
                    })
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

    /// Whether the callable body selected by the frontend can complete without a return.
    pub(crate) fn call_may_return_implicitly(
        &self,
        module: usize,
        function: ruff_python_ast::StmtFunctionDef<'_>,
    ) -> bool {
        use ty_python_core::reachability_constraints::ScopedReachabilityConstraintId;

        let file = self.db.program_file(self.files[module]);
        let index = ty_python_core::semantic_index(&self.db, file);
        let Some(scope) =
            index.try_node_scope(ty_python_core::scope::NodeWithScopeRef::Function(function))
        else {
            return true;
        };
        function.is_async()
            || scope.is_generator_function(index)
            || index
                .use_def_map(&self.db, scope)
                .end_of_scope_reachability()
                != ScopedReachabilityConstraintId::ALWAYS_FALSE
    }

    /// Whether an outer raise rules out a normal exit from this source function.
    pub(crate) fn nonreturning_function(
        &self,
        module: usize,
        function: ruff_python_ast::StmtFunctionDef<'_>,
    ) -> bool {
        function.decorator_list().is_empty()
            && function
                .body()
                .iter()
                .any(ruff_python_ast::Stmt::is_raise_stmt)
            && !self.call_may_return_implicitly(module, function)
            && explicit_returns(function).is_empty()
    }

    pub(crate) fn has_reachable_return(
        &self,
        module: usize,
        returns: &[ruff_python_ast::StmtReturn<'_>],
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
        function: ruff_python_ast::StmtFunctionDef<'_>,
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
        Self::with_storage(root, extension_roots, storage)
    }

    /// Initialize the project inputs and rule set over independent Salsa storage.
    fn with_storage(
        root: &Path,
        extension_roots: &[PathBuf],
        storage: salsa::Storage<Database>,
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
        let provider_stub = |name: &'static str| project.join(name);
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
                provider_stub("unittest/mock.pyi"),
                include_str!("../stdlib/unittest/mock.pyi"),
            ),
        ] {
            system
                .fs()
                .write_file_all(path, stub)
                .map_err(|error| error.to_string())?;
        }
        // Keep ty resolution aligned with the runtime provider selection.
        // A stand-in .pyi in the project would hide the installed source.
        if extension_roots.is_empty() {
            for (path, stub) in [
                (
                    provider_stub("tomli.pyi"),
                    "from tomllib import load as load, loads as loads\n",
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
            files: Arc::default(),
            system,
            vendored,
            analysis: Arc::new(AnalysisSettings {
                respect_type_ignore_comments: false,
                ..AnalysisSettings::default()
            }),
        };
        settings.search_paths.try_register_static_roots(&db);
        ProgramConfig::new(&db, settings);
        // Lowering queries types with lints disabled. Tracking the rules invalidates
        // these cached queries when the full check enables diagnostics.
        DiagnosticRules::new(&db, Arc::default(), Arc::default());
        Ok(Self {
            db,
            files: Vec::new(),
            declarations: Vec::new(),
            tuple_spreads: Vec::new(),
            rules: Arc::new(rules),
            root: PathBuf::from(root),
            extension_roots: extension_roots.to_vec(),
            hint_reads: Cell::new(0),
            limited_hints_at: Cell::new(None),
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
            let checked =
                Self::checked_parse(&self.db, self.parsed(file), path, source, input, kind)?;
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
        let file = || Span::from(ruff_source_file::SourceFileBuilder::new(path, source).finish());

        if let Some(issue) = input.first_issue(
            parsed
                .errors()
                .first()
                .map(|e| e.location.start().to_usize()),
        ) {
            let end = TextSize::try_from(issue.offset).unwrap();
            let start = source[..issue.offset].rfind('\n').map_or(0, |i| i + 1);
            let indent = TextRange::new(TextSize::try_from(start).unwrap(), end);
            let mut diagnostic = phase::at(
                file().with_range(indent),
                format!("{}: {}", issue.kind, issue.message),
            );
            if issue.kind == "TabError" {
                diagnostic.help("replace leading tabs with spaces throughout this block");
            }
            return Err(render(&diagnostic, &DummyFileResolver));
        }
        if let Some(error) = parsed.errors().first() {
            return Err(render(
                &syntax_error(file(), parsed.tokens(db), error),
                &DummyFileResolver,
            ));
        }
        check_scope_syntax(source, parsed.syntax(), None)
            .map_err(|error| format!("{path}:{error}"))?;
        let tokens = parsed.tokens(db);
        check_handler_count(tokens).map_err(|error| format!("{path}: {error}"))?;
        // Source files additionally restrict form feeds in suite and replacement-field indentation.
        if kind != crate::SourceKind::Command {
            check_form_feeds(source, tokens).map_err(|error| format!("{path}: {error}"))?;
        }
        let mut limits = SuiteLimits {
            tokens,
            scope_start: TextSize::default(),
            active_managers: 0,
            error: None,
        };
        limits.visit_body(parsed.syntax().body());
        if let Some(error) = limits.error {
            return Err(format!("{path}: {error}"));
        }
        let spreads = if tokens.iter().any(|token| token.kind() == TokenKind::Star) {
            tuple_displays::check(parsed.syntax().body()).map_err(|(node, reason)| {
                format!(
                    "{path}:{}",
                    crate::frontend::diagnostic_message(source, &node, reason)
                )
            })?
        } else {
            HashMap::new()
        };
        inferred_shapes::check(parsed.syntax().body(), tokens).map_err(|(node, reason)| {
            format!(
                "{path}:{}",
                crate::frontend::diagnostic_message(source, &node, reason)
            )
        })?;
        Ok((parsed, spreads))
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

    fn write_file(&mut self, path: &str, source: &str) -> Result<File, String> {
        self.seed_parser_input(Path::new(path), source)?;
        system_path_to_file(&self.db, path).map_err(|error| error.to_string())
    }

    pub(crate) fn prepare_field_dependencies(&self, graph: &crate::modules::SourceGraph) {
        for (id, segment) in graph.initializers(true) {
            infer_constructor_scopes(&self.db, self.files[id], segment.start, segment.end);
        }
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

    fn copy_for_diagnostics(&self, script_entry: Option<File>) -> Result<Self, String> {
        let mut copy =
            Self::with_storage(&self.root, &self.extension_roots, salsa::Storage::default())?;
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
        function: ruff_python_ast::StmtFunctionDef<'_>,
        mut store: impl FnMut(&str, Expr<'_>) -> Option<()>,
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
        if owner.node(&parsed) != function {
            return None;
        }
        for (_, definition, _) in index.use_def_map(&self.db, scope).definitions_with_usage() {
            match definition.kind(&self.db) {
                DefinitionKind::Assignment(a) if a.owner() == BindingsOwner::Definition => {
                    store(a.target(&parsed).as_name_expr()?.id(), a.value(&parsed))?;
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
        function: ruff_python_ast::StmtFunctionDef<'_>,
    ) -> bool {
        self.indexed_generator(self.files[module], function) == Some(true)
    }

    fn indexed_generator(
        &self,
        file: File,
        function: ruff_python_ast::StmtFunctionDef<'_>,
    ) -> Option<bool> {
        let index = ty_python_core::semantic_index(&self.db, self.db.program_file(file));
        index
            .try_node_scope(ty_python_core::scope::NodeWithScopeRef::Function(function))
            .map(|scope| scope.is_generator_function(index))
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
                        && f.parameters().iter_keyword_only().next().is_none()
                        && f.parameters()
                            .iter_non_variadic()
                            .all(|p| p.default().is_none())
                        && parsed
                            .suite()
                            .get(parsed.suite().partition_point(|s| s.start() < f.start()))
                            .is_some_and(|s| s.start() == f.start())
                })
            })
    }

    /// Return the class sites whose decorator uses a selected module binding.
    pub(crate) fn classes_with_module_decorator(
        &self,
        module: usize,
        parsed: &ParsedModuleRef,
        selected: impl Fn(Expr<'_>) -> bool,
    ) -> std::collections::HashSet<TextSize> {
        use ty_python_core::scope::{NodeWithScopeKind, ScopeKind};
        let index =
            ty_python_core::semantic_index(&self.db, self.db.program_file(self.files[module]));
        let applies = |decorator: ruff_python_ast::Decorator<'_>| {
            let target = match decorator.expression().classify() {
                ruff_python_ast::ExprKind::Call(call) => call.func(),
                expression => expression.view(),
            };
            if !selected(target) {
                return false;
            }
            let mut root = target;
            while let ruff_python_ast::ExprKind::Attribute(attribute) = root.classify() {
                root = attribute.value();
            }
            let Some(name) = root.as_name_expr() else {
                return false;
            };
            let scope = index.expression_scope_id(&root);
            let table = index.place_table(scope);
            let Some(symbol) = table.symbol_id(name.id()) else {
                return false;
            };
            index.symbol_resolves_to_global_scope(symbol, scope)
                || index.scope(scope).kind() == ScopeKind::Class
                    && table.symbol(symbol).is_local()
                    && index.try_expression_use_id(root).is_some_and(|use_id| {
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
                    .decorator_list()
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
        suite: ruff_python_ast::Suite<'_>,
        entry: bool,
    ) -> HashSet<TextRange> {
        let mut candidates = Vec::new();
        for stmt in suite {
            match stmt.classify() {
                ruff_python_ast::StmtKind::Import(import) => candidates.extend(
                    import
                        .names()
                        .iter()
                        .enumerate()
                        .map(|(i, alias)| (import.names().slice(i..i + 1), alias.range())),
                ),
                // IMPORT_FROM reads the complete fromlist. Imported modules
                // can re-export these names even without a local reader.
                ruff_python_ast::StmtKind::ImportFrom(import)
                    if entry
                        && import
                            .module()
                            .as_ref()
                            .is_none_or(|m| m.as_str() != "__future__")
                        && import.names().iter().all(|a| a.name().as_str() != "*") =>
                {
                    candidates.push((import.names(), stmt.range()));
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
                    let name = a.asname().unwrap_or(a.name()).as_str();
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

    /// An unused declaration in a top-level function cannot change a closure's binding.
    pub(crate) fn unused_global_declaration(
        &self,
        module: usize,
        name: ruff_python_ast::Identifier<'_>,
    ) -> bool {
        let index =
            ty_python_core::semantic_index(&self.db, self.db.program_file(self.files[module]));
        index.try_expression_scope_id(&name).is_some_and(|scope| {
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

    pub(crate) fn explicitly_global(&self, module: usize, target: Expr<'_>) -> bool {
        let ruff_python_ast::ExprKind::Name(name) = target.classify() else {
            return false;
        };
        let index =
            ty_python_core::semantic_index(&self.db, self.db.program_file(self.files[module]));
        index.try_expression_scope_id(&target).is_some_and(|scope| {
            let table = index.place_table(scope);
            table
                .symbol_id(name.id())
                .is_some_and(|id| table.symbol(id).is_global())
        })
    }

    fn sole_binding(
        &self,
        module: usize,
        expression: Expr<'_>,
    ) -> Option<ty_python_core::definition::Definition<'_>> {
        self.hint_reads.set(self.hint_reads.get() + 1);
        self.reaching_binding(module, expression)
    }

    fn reaching_binding(
        &self,
        module: usize,
        expression: Expr<'_>,
    ) -> Option<ty_python_core::definition::Definition<'_>> {
        self.file_binding(self.files[module], expression)
    }

    fn file_binding(
        &self,
        file: File,
        expression: Expr<'_>,
    ) -> Option<ty_python_core::definition::Definition<'_>> {
        bindings::binding_at_use(&self.db, file, &expression)
    }

    pub(crate) fn reads_parameter(&self, module: usize, expr: Expr<'_>) -> bool {
        let file = self.files[module];
        self.parameter_read(file, &self.parsed(file), &expr)
            .is_some()
    }

    pub(crate) fn stored_value<'a>(
        &self,
        module: usize,
        name: Expr<'_>,
        parsed: &'a ParsedModuleRef,
    ) -> Option<StoredValue<'a>> {
        use ty_python_core::definition::{DefinitionKind, TargetKind};
        name.as_name_expr()?;
        let def = self.sole_binding(module, name)?;
        match def.kind(&self.db) {
            DefinitionKind::Parameter(_) | DefinitionKind::LambdaParameter(_) => {
                Some(StoredValue::Parameter)
            }
            DefinitionKind::Assignment(assign) if assign.unpack().is_none() => {
                Some(StoredValue::Expression(assign.value(parsed)))
            }
            DefinitionKind::For(binding)
                if !binding.is_async() && matches!(binding.target_kind(), TargetKind::Single) =>
            {
                Some(StoredValue::IterationItem(binding.iterable(parsed)))
            }
            _ => None,
        }
    }

    /// The read must reach one assignment in this method's defining class.
    pub(crate) fn class_assignment_value<'a>(
        &self,
        class: crate::modules::DefinitionId,
        expression: Expr<'_>,
        parsed: &'a ParsedModuleRef,
    ) -> Option<Expr<'a>> {
        expression.as_name_expr()?;
        let def = self.reaching_binding(class.module, expression)?;
        let owner = def.scope(&self.db).node(&self.db).as_class()?.node(parsed);
        if !owner.is_same_node(parsed.suite().get(class.statement)?.as_class_def_stmt()?) {
            return None;
        }
        let ty_python_core::definition::DefinitionKind::Assignment(assign) = def.kind(&self.db)
        else {
            return None;
        };
        assign.unpack().is_none().then(|| assign.value(parsed))
    }

    /// The given target must be the sole binding reaching this read.
    pub(crate) fn has_binding_at(
        &self,
        module: usize,
        expression: Expr<'_>,
        target: TextRange,
        parsed: &ParsedModuleRef,
    ) -> bool {
        self.sole_binding(module, expression)
            .is_some_and(|def| def.kind(&self.db).target_range(parsed) == target)
    }

    /// Check the reaching declaration of the original callee. A forwarded call can
    /// reuse an original call's index while substituting a different function.
    pub(crate) fn original_callee_is_annotated_parameter(
        &self,
        module: usize,
        call: ruff_python_ast::ExprCall<'_>,
        operand: TextRange,
        parsed: &ParsedModuleRef,
    ) -> Option<bool> {
        let index =
            ty_python_core::semantic_index(&self.db, self.db.program_file(self.files[module]));
        let source = crate::syntax::source_expression(parsed, call.into())?;
        index.try_expression_scope_id(&source)?;
        let original = source.as_call_expr()?;
        original.arguments().range().contains_range(operand)
            .then(|| self.sole_binding(module, original.func()).is_some_and(|def| {
                matches!(def.kind(&self.db), ty_python_core::definition::DefinitionKind::Parameter(p)
                    if p.node(parsed).annotation().is_some())
            }))
    }

    /// Only eager global reads with no reaching definition can fall back to a builtin here.
    pub(crate) fn is_unbound_module_read(&self, module: usize, expression: Expr<'_>) -> bool {
        self.hint_reads.set(self.hint_reads.get() + 1);
        let index =
            ty_python_core::semantic_index(&self.db, self.db.program_file(self.files[module]));
        let global = ty_python_core::FileScopeId::global();
        if index.try_expression_scope_id(&expression) != Some(global) {
            return false;
        }
        let Some(use_id) = index.try_expression_use_id(expression) else {
            return false;
        };
        index
            .use_def_map(&self.db, global)
            .bindings_at_use(use_id)
            .all(|binding| binding.binding.definition().is_none())
    }

    /// Resolve a module alias at the expression that reads it.
    pub(crate) fn module_name_at(&self, module: usize, expression: Expr<'_>) -> Option<&str> {
        self.module_name_in_file(self.files[module], expression)
    }

    /// Resolve the module type at a use in an indexed file.
    fn module_name_in_file(&self, file: File, expression: Expr<'_>) -> Option<&str> {
        let model = SemanticModel::new(&self.db, self.db.program_file(file));
        let ty_python_semantic::types::Type::ModuleLiteral(owner) =
            expression.inferred_type(&model)?
        else {
            return None;
        };
        Some(owner.module(&self.db).name(&self.db).as_str())
    }

    pub(crate) fn is_stdlib_module(&self, module: usize, expression: Expr<'_>, name: &str) -> bool {
        self.hint_reads.set(self.hint_reads.get() + 1);
        self.module_name_at(module, expression) == Some(name)
    }

    /// Only the stdlib function can add a literal dependency, even if a local shares its spelling.
    pub(crate) fn is_stdlib_function(
        &self,
        module: usize,
        expression: Expr<'_>,
        owner: &str,
        name: &str,
    ) -> bool {
        self.hint_reads.set(self.hint_reads.get() + 1);
        let model = SemanticModel::new(&self.db, self.db.program_file(self.files[module]));
        resolves_to_stdlib_function(&model, expression, owner, name)
    }

    /// Recognize the sealed regex receiver even when its pattern cannot be lowered statically.
    pub(crate) fn is_regex_pattern(&self, module: usize, expression: Expr<'_>) -> bool {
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

    pub(crate) fn data_attribute(
        &self,
        module: usize,
        expression: ruff_python_ast::Expr<'_>,
    ) -> bool {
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
        expression: Expr<'_>,
        attribute: ruff_python_ast::ExprAttribute<'_>,
    ) -> bool {
        use ty_python_semantic::types::{
            Type as Ty, ide_support::static_member_type_for_attribute,
        };
        let model = SemanticModel::new(&self.db, self.db.program_file(self.files[module]));
        matches!(
            attribute.value().inferred_type(&model),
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
        attribute: ruff_python_ast::ExprAttribute<'_>,
    ) -> bool {
        use ty_python_semantic::types::{
            Type as Ty, ide_support::static_member_type_for_attribute,
        };
        // Some protocol slots have no declaration in typeshed, even on exact builtins.
        if ruff_python_ast::helpers::is_dunder(attribute.attr().as_str()) {
            return false;
        }
        self.hint_reads.set(self.hint_reads.get() + 1);
        let model = SemanticModel::new(&self.db, self.db.program_file(self.files[module]));
        matches!(attribute.value().inferred_type(&model), Some(Ty::LiteralValue(value)) if !value.is_enum())
            && static_member_type_for_attribute(&model, attribute).is_none()
    }

    pub(crate) fn is_special_form(
        &self,
        module: usize,
        expression: Expr<'_>,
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

    /// Resolve an indexed class reference using the annotation's declaring scope.
    pub(crate) fn annotation_class(
        &self,
        module: usize,
        annotation: Expr<'_>,
    ) -> Option<AnnotationClass> {
        use ty_python_semantic::types::{Type, TypeDefinition};

        // Recursively parsed string contents have no node in the indexed module.
        let parsed = self.parsed(self.files[module]);
        let annotation = crate::syntax::source_expression(&parsed, annotation)?;
        let spelling = match annotation.classify() {
            ruff_python_ast::ExprKind::StringLiteral(s)
                if ruff_python_stdlib::identifiers::is_identifier(s.value().to_str()) =>
            {
                Some(s.value().to_str())
            }
            ruff_python_ast::ExprKind::Name(n) if !self.declarations.is_empty() => Some(n.id()),
            ruff_python_ast::ExprKind::Attribute(_) if !self.declarations.is_empty() => None,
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
        // In an evaluated alias (e.g. T = Packet | str) ty gives the
        // class object itself. In a type position it normally gives the
        // instance. Resolve both through the selected definition. Falling
        // back to the spelling would misread a shadowed builtin.
        let class_type = if matches!(ty, Type::NominalInstance(_) | Type::ClassLiteral(_)) {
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
        })
    }

    /// Resolve a bare `object` base at the point where the class is defined.
    pub(crate) fn builtin_object_base(&self, module: usize, base: Expr<'_>) -> bool {
        base.as_name_expr()
            .is_some_and(|name| name.id() == "object")
            && self.is_known_class(module, base, ty_python_semantic::types::KnownClass::Object)
    }

    /// The native list and tuple storage belongs to the exact builtins, even through an alias.
    pub(crate) fn is_builtin_sequence_class(&self, module: usize, expression: Expr<'_>) -> bool {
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
        expression: Expr<'_>,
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
    pub(crate) fn is_class_object(&self, module: usize, expr: Expr<'_>) -> bool {
        self.hint_reads.set(self.hint_reads.get() + 1);
        let model = SemanticModel::new(&self.db, self.db.program_file(self.files[module]));
        expr.inferred_type(&model)
            .is_some_and(|ty| ty.is_class_literal())
    }

    /// Check the class definition at the use site, including aliases and local shadowing.
    pub(crate) fn is_stdlib_class(
        &self,
        module: usize,
        expr: Expr<'_>,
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
    pub(crate) fn is_collections_storage_base(&self, module: usize, base: Expr<'_>) -> bool {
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
        expression: Expr<'_>,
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
        attr: ruff_python_ast::ExprAttribute<'_>,
    ) -> bool {
        use ty_python_semantic::types::{ProgramEnvironment, Type as Ty};
        self.hint_reads.set(self.hint_reads.get() + 1);
        let program = self.db.program_file(self.files[module]);
        let model = SemanticModel::new(&self.db, program);
        if !matches!(attr.inferred_type(&model), Some(Ty::BoundMethod(_))) {
            return false;
        }
        let Some(receiver @ Ty::NominalInstance(_)) = attr.value().inferred_type(&model) else {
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

    fn inferred_layout_type(
        &self,
        module: usize,
        value: Expr<'_>,
    ) -> Option<ty_python_semantic::types::Type<'_>> {
        if matches!(
            value.classify(),
            ruff_python_ast::ExprKind::Tuple(_)
                | ruff_python_ast::ExprKind::List(_)
                | ruff_python_ast::ExprKind::Set(_)
                | ruff_python_ast::ExprKind::Dict(_)
        ) {
            return None;
        }
        self.inferred_operand_type(self.db.program_file(self.files[module]), value)
    }

    fn inferred_operand_type<'db>(
        &'db self,
        file: ProgramFile<'db>,
        value: Expr<'_>,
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
            Err(payload) => {
                let revision = salsa::plumbing::current_revision(&self.db);
                if payload.is::<LayoutHintLimit>() {
                    self.limited_hints_at.set(Some(revision));
                    None
                } else if self.limited_hints_at.get() == Some(revision)
                    && matches!(
                        payload.downcast_ref(),
                        Some(salsa::Cancelled::PropagatedPanic)
                    )
                {
                    // A second hint can depend on the same cycle we just abandoned.
                    None
                } else {
                    std::panic::resume_unwind(payload)
                }
            }
        }
    }

    pub(crate) fn operand_types(&self, module: usize) -> OperandTypes<'_> {
        OperandTypes {
            session: self,
            module,
        }
    }

    /// Get a scalar layout hint for an operand in its own lexical scope.
    pub(crate) fn scalar_type(&self, module: usize, value: Expr<'_>) -> Option<crate::ir::Type> {
        self.inferred_scalar_layout(module, value, ScalarMatch::Assignable)
    }

    fn inferred_scalar_layout(
        &self,
        module: usize,
        value: Expr<'_>,
        rule: ScalarMatch,
    ) -> Option<crate::ir::Type> {
        use ty_python_semantic::types::ProgramEnvironment;
        let ty = self.inferred_layout_type(module, value)?;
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

    /// A candidate element layout for a fresh **kwargs dictionary whose
    /// only writes have all been enumerated. This is a storage hint: every
    /// lowered assignment must still check against the selected layout.
    pub(crate) fn keyword_store_layout(
        &self,
        module: usize,
        writes: &[Expr<'_>],
    ) -> Option<(crate::ir::Type, bool)> {
        use crate::ir::Type;
        use ty_python_semantic::types::{ProgramEnvironment, Type as Ty};
        let db = &self.db;
        let env = ProgramEnvironment::from_file(db.program_file(self.files[module]));
        let mut payload = None;
        let mut nullable = false;
        for value in writes {
            let inferred = self.inferred_layout_type(module, *value)?;
            let arms = match inferred {
                Ty::Union(union) => union.elements(db),
                _ => std::slice::from_ref(&inferred),
            };
            for &arm in arms {
                if arm.is_none(db) {
                    nullable = true;
                    continue;
                }
                let ty = match arm {
                    Ty::LiteralValue(literal) if !literal.is_enum() => {
                        Self::scalar_layout(db, &env, arm, ScalarMatch::Assignable)
                    }
                    _ => Self::scalar_layout(db, &env, arm, ScalarMatch::Exact),
                }?;
                // Never choose a numeric representation that might widen
                // an integer or erase a bool/int distinction.
                if !matches!(ty, Type::Bool | Type::Int | Type::Str | Type::Bytes)
                    || payload.replace(ty).is_some_and(|prior| prior != ty)
                {
                    return None;
                }
            }
        }
        Some((payload?, nullable))
    }

    pub(crate) fn insertion_scalar(
        &self,
        module: usize,
        value: Expr<'_>,
    ) -> Option<crate::ir::Type> {
        use ty_python_semantic::types::{KnownClass, ProgramEnvironment, Type as Ty, UnionType};
        let ty = self.inferred_layout_type(module, value)?;
        if matches!(ty, Ty::Never | Ty::Divergent(_)) {
            return None;
        }
        let env = ProgramEnvironment::from_file(self.db.program_file(self.files[module]));
        if let Some(ty) = Self::scalar_layout(&self.db, &env, ty, ScalarMatch::Assignable) {
            return Some(ty);
        }
        // Truth-narrowed intersections can also have a fixed string layout.
        let text = KnownClass::Str.to_instance(&self.db, &env);
        (UnionType::from_two_elements(&self.db, &env, ty, text) == text)
            .then_some(crate::ir::Type::Str)
    }

    /// Recognize the canonical tuple[str, ...] type across calls, attributes and names.
    pub(crate) fn is_string_tuple(&self, module: usize, value: Expr<'_>) -> bool {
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
    pub(crate) fn is_string_list(&self, module: usize, value: Expr<'_>) -> bool {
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
        self.parsed(sys).syntax().body().iter().any(|stmt| {
            matches!(stmt.classify(), ruff_python_ast::StmtKind::AnnAssign(a) if a.target().as_name_expr().is_some_and(|name| name.id() == "argv") && a.target().inferred_type(&sys_model) == Some(actual))
        })
    }

    pub(crate) fn bottom_return_annotation(&self, module: usize, value: Expr<'_>) -> bool {
        let parsed = self.parsed(self.files[module]);
        let Some(value) = crate::syntax::source_expression(&parsed, value) else {
            return false;
        };
        let model = SemanticModel::new(&self.db, self.db.program_file(self.files[module]));
        matches!(
            annotation_type(&self.db, &model, value),
            Some(ty_python_semantic::types::Type::Never)
        )
    }

    pub(crate) fn is_never(&self, module: usize, value: ruff_python_ast::Expr<'_>) -> bool {
        self.hint_reads.set(self.hint_reads.get() + 1);
        let model = SemanticModel::new(&self.db, self.db.program_file(self.files[module]));
        matches!(
            value.inferred_type(&model),
            Some(ty_python_semantic::types::Type::Never)
        )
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
        // Source and layout diagnostics filter the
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
                rules.enable(
                    lint,
                    Severity::Error,
                    ty_python_semantic::lint::LintSource::Default,
                );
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
        declarations: DeclaredSignatures<'_>,
        errors: &mut Vec<(TextSize, Diagnostic)>,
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
        let mut check = |call: ruff_python_ast::ExprCall<'_>| -> Option<()> {
            let name = call.func().as_name_expr()?;
            if !ranges.iter().any(|r| r.range.contains_range(call.range()))
                || call.func().inferred_type(&model)? != ty_python_semantic::types::Type::Never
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
            if !function.decorator_list().is_empty() || function.type_params().is_some() {
                return None;
            }
            let owner_model = SemanticModel::new(db, db.program_file(owner));
            for (index, declared) in function.parameters().iter_non_variadic().enumerate() {
                let param = &declared;
                if declarations
                    .parameters(db)
                    .contains(&(owner, declared.range()))
                    && let Some(value) = crate::frontend::known_declared_argument(
                        call.arguments(),
                        function.parameters(),
                        index,
                        param.name().as_str(),
                    )
                    && let Some(expected) = param.inferred_type(&owner_model)
                    && let Some(actual) = value.inferred_type(&model)
                    && let Some(mut error) =
                        Self::scalar_contract_error(&model, expected, &value, actual, || false)
                {
                    if let Some(annotation) = param.annotation() {
                        error.annotate(type_declaration(
                            owner,
                            annotation,
                            "parameter type declared here",
                        ));
                    }
                    errors.push((value.start(), error));
                }
            }
            Some(())
        };
        let mut body: ruff_python_ast::Suite<'_> = parsed.suite();
        for dead in ranges {
            body = body.slice(body.partition_point(|stmt| stmt.end() <= dead.range.start())..);
            let (affected, remaining) =
                body.split_at(body.partition_point(|stmt| stmt.start() < dead.range.end()));
            ruff_python_ast::helpers::any_over_body(affected, |expr| {
                if let ruff_python_ast::ExprKind::Call(call) = expr.classify() {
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
        modules: &'a [crate::modules::SourceModule],
        skipped: Option<&'a [Vec<TextRange>]>,
        overloads: &'a [Vec<CheckedDiagnostic>],
    ) -> Vec<ClosedFileRoot<'a>> {
        assert_eq!(modules.len(), self.files.len());
        modules
            .iter()
            .zip(&self.files)
            .enumerate()
            .map(|(id, (module, &file))| {
                let project = module.is_program_source().then_some(module.path.as_path());
                ClosedFileRoot {
                    file,
                    role: ClosedFileRole {
                        supplies_declarations: !module.bundled && !module.is_namespace(),
                        first_party: project.is_some(),
                        program: project
                            .is_some_and(|path| path.extension().is_none_or(|ext| ext != "pyi")),
                    },
                    original: project.map(|path| (id, path)),
                    skipped: skipped.map_or(&[], |ranges| ranges[id].as_slice()),
                    overloads: overloads.get(id).map_or(&[], Vec::as_slice),
                }
            })
            .collect()
    }

    pub(crate) fn closed_program_errors(
        &self,
        roots: &[ClosedFileRoot<'_>],
        native: Option<&crate::frontend::phase::Report>,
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
                        && let Some(annotation) = function.returns()
                        && !scope.file_scope_id(&self.db).is_generator_function(index)
                    {
                        let scope = scope.file_scope_id(&self.db);
                        result_scopes.entry(file).or_default().push(scope);
                        if written_return.is_none()
                            && let Some((module, path)) = root.original
                            && root.role.program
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
                    for parameter in function.parameters().iter() {
                        let Some(annotation) = parameter.annotation() else {
                            continue;
                        };
                        parameters.push((file, parameter.range()));
                        // A default is a declaration-time value even if no call
                        // ever supplies the parameter. ty accepts scalar subtypes.
                        let Some(value) = parameter.default().filter(|_| root.role.program) else {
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
                            && let Some(mut error) = Self::scalar_contract_error(
                                &model,
                                expected,
                                &value,
                                actual,
                                || true,
                            )
                            && !Self::written_scalar_union_accepts(&model, annotation, actual)
                            && !index.is_in_type_checking_block(
                                scope.file_scope_id(&self.db),
                                function.range(),
                            )
                            && !excluded
                                .iter()
                                .any(|r| r.range.contains_range(value.range()))
                        {
                            error.annotate(type_declaration(
                                file,
                                annotation,
                                "parameter type declared here",
                            ));
                            defaults
                                .entry(file)
                                .or_default()
                                .push((value.start(), error));
                        }
                    }
                    if root.role.program
                        && function.decorator_list().is_empty()
                        && function.type_params().is_none()
                        && (function.returns().is_some() || parameters.len() != parameter_start)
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
        let project_files = roots.iter().filter(|root| root.role.program);
        let mut errors = Vec::new();
        for root in project_files.clone() {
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
                self.dormant_call_errors(file, declarations, &mut dormant);
            }
            // The default body check covers ty's declaration rules on the same bindings.
            let checked = CheckedFile::new(
                &self.db,
                file,
                root.skipped,
                root.overloads,
                FileChecks::DeclaredSignatures,
                true,
                Some(declarations),
                Some(originals),
                result_scopes.get(&file).map_or(&[][..], Vec::as_slice),
            );
            let ty_errors = file_errors(&self.db, checked).as_slice();
            let mut exact = Vec::new();
            let returns = result_scopes.get(&file).map_or(&[][..], Vec::as_slice);
            self.exact_operands(
                root,
                declarations.program_files(&self.db),
                returns,
                ty_errors,
                &mut exact,
            );
            // Merge source diagnostics in operand order, including cached ty-clean bodies.
            let mut dormant: Vec<_> = dormant
                .into_iter()
                .map(|(start, error)| (start, error, false))
                .chain(exact.into_iter().map(|(start, error)| (start, error, true)))
                .collect();
            dormant.sort_by_key(|(start, _, _)| *start);
            let mut dormant = dormant.into_iter().peekable();
            for error in ty_errors {
                while let Some((_, diagnostic, _)) = dormant.next_if(|(start, _, exact_call)| {
                    error.range.is_none_or(|r| {
                        *start <= r.start()
                            || *exact_call
                                && CALL_ARGUMENT_RULES.contains(&error.rule.as_str())
                                && r.contains(*start)
                    })
                }) {
                    errors.push(render(&diagnostic, &self.db));
                }
                let original = native.and_then(|report| {
                    let (owner, _) = error.declaration?;
                    let declaration = roots.iter().find(|root| root.file == owner)?.original;
                    Self::matching_original_operand(error, declaration, root.original, report)
                });
                errors.push(original.map_or_else(|| error.rendered.clone(), ToString::to_string));
            }
            errors.extend(dormant.map(|(_, diagnostic, _)| render(&diagnostic, &self.db)));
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
        for root in project_files {
            let file = root.file;
            if let Some(scopes) = result_scopes.get(&file)
                && let Some(error) = dormant_returns(
                    &self.db,
                    file,
                    scopes.clone(),
                    root.skipped.to_vec(),
                    root.overloads
                        .iter()
                        .filter_map(|check| match check {
                            CheckedDiagnostic::EqualityDecline(range) => Some(*range),
                            _ => None,
                        })
                        .collect(),
                )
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
        report: &'a crate::frontend::phase::Report,
    ) -> Option<&'a crate::frontend::phase::Report> {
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
}

/// The earliest write to a module name through its namespace or a checked literal.
#[salsa::tracked]
fn first_global_item_write(
    db: &dyn Db,
    file: File,
    key: String,
    bound: TextSize,
) -> Option<TextSize> {
    let source = db.program_file(file);
    let parsed = ruff_db::parsed::parsed_module(db, source.python_file(db)).load(db);
    let model = SemanticModel::new(db, source);
    for stmt in parsed.suite() {
        if let Some(assignment) = stmt.as_assign_stmt() {
            for item in assignment
                .targets()
                .iter()
                .filter_map(Expr::as_subscript_expr)
            {
                let Some(literal) = item.slice().as_string_literal_expr() else {
                    continue;
                };
                let name = literal.value().to_str();
                if item.start() < bound || name != key {
                    continue;
                }
                let Some(call) =
                    bindings::assigned_value(db, file, &parsed, item.value(), |x| x.is_name_expr())
                        .and_then(Expr::as_call_expr)
                else {
                    continue;
                };
                if call.arguments().is_empty()
                    && resolves_to_stdlib_function(&model, call.func(), "builtins", "globals")
                {
                    return Some(item.start());
                }
            }
        }
    }
    None
}

/// Return the single global binding of a name read by a deferred function.
fn sole_global_name<'db>(
    model: &SemanticModel<'db>,
    name: ruff_python_ast::ExprName<'_>,
) -> Option<ty_python_core::definition::Definition<'db>> {
    let index = ty_python_core::semantic_index(model.db(), model.program_file());
    let scope = FileScopeId::global();
    let symbol = index.place_table(scope).symbol_id(name.id())?;
    let mut definitions = index
        .use_def_map(model.db(), scope)
        .end_of_scope_symbol_bindings(symbol);
    let binding = definitions.next()?.binding.definition()?;
    definitions.next().is_none().then_some(binding)
}

/// A namespace store changes the call shape only while its binding is current.
fn changed_module_binding<'db>(
    db: &'db dyn Db,
    model: &SemanticModel<'db>,
    value: Expr<'_>,
    definition: ty_python_core::definition::Definition<'db>,
) -> bool {
    let caller = model.file();
    let index = ty_python_core::semantic_index(db, model.program_file());
    let scope = index.try_expression_scope_id(&value);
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
    let Some(symbol) = index.place_table(scope).symbol_id(name.id()) else {
        return false;
    };
    index.symbol_resolves_to_global_scope(symbol, scope)
        && bindings::binding_at_use(db, caller, &value)
            .or_else(|| sole_global_name(model, name))
            .is_some_and(|binding| written(binding, name.id().to_string()))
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
                attr.attr().as_str(),
                "__code__" | "__defaults__" | "__kwdefaults__"
            ) && let Some(ty @ Type::FunctionLiteral(_)) = attr.value().inferred_type(&model)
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
    name: ruff_python_ast::ExprName<'_>,
    aliases: ImportAliasResolution,
) -> Option<ty_python_core::definition::Definition<'db>> {
    use ty_python_semantic::types::ide_support::{ResolvedDefinition, definitions_for_name};
    let bindings = definitions_for_name(model, name.id(), name.into(), aliases);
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
    UnboundLocalRead(TextRange),
    Decorator(TextRange),
    RuntimeOverload(TextRange),
    OptionalLockContext(TextRange),
    Call(TextRange),
    NonCallable(TextRange),
    InertReturn(TextRange),
    EqualityDecline(TextRange),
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
    /// A failed lookup with a proven ModuleNotFoundError handler.
    CaughtImport(TextRange),
    /// Implicit module metadata bound by the source loader.
    SpecName(TextRange),
    BuiltinImport(TextRange),
    BuiltinAttribute(TextRange),
    ExcessArgument(TextRange),
    PositionalKeyword(TextRange),
    ArgumentType(TextRange),
    RepeatedKeyword(TextRange),
    CheckedIteration(TextRange),
    CallableKey(TextRange),
}

impl CheckedDiagnostic {
    pub(crate) fn sort_key(self) -> (TextSize, TextSize, u8) {
        let (range, kind) = match self {
            Self::AbstractClassCall(range) => (range, 9),
            Self::UnboundLocalRead(range) => (range, 10),
            Self::Decorator(range) => (range, 0),
            Self::OptionalLockContext(range) => (range, 7),
            Self::Call(range) => (range, 1),
            Self::NonCallable(range) => (range, 12),
            Self::Keyword(range) => (range, 2),
            Self::CheckedIndexRead(range) => (range, 3),
            Self::RepeatedKeyword(range) => (range, 11),
            Self::MissingArgument(range) => (range, 4),
            Self::SpecName(range) => (range, 21),
            Self::CaughtImport(range) => (range, 19),
            Self::BuiltinImport(range) => (range, 5),
            Self::BuiltinAttribute(range) => (range, 14),
            Self::ExcessArgument(range) => (range, 6),
            Self::InertReturn(range) => (range, 13),
            Self::EqualityDecline(range) => (range, 22),
            Self::PartialSignature(range) => (range, 18),
            Self::PositionalKeyword(range) => (range, 7),
            Self::DictDeletion(range) => (range, 8),
            Self::DeferredNames(range) => (range, 9),
            Self::CheckedIteration(range) => (range, 10),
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
            Self::UnboundLocalRead(read) | Self::SpecName(read) => {
                diagnostic == "unresolved-reference" && read == range
            }
            Self::Decorator(decorator) => {
                diagnostic == "no-matching-overload" && decorator.contains_range(range)
            }
            Self::Call(call) => diagnostic == "no-matching-overload" && call == range,
            Self::NonCallable(call) => diagnostic == "call-non-callable" && call == range,
            Self::InertReturn(annotation) => diagnostic == "empty-body" && annotation == range,
            Self::EqualityDecline(expr) => diagnostic == "invalid-return-type" && expr == range,
            Self::NativeReturn(_) => false,
            Self::NativeOperand { .. } => false, // Requires a matching declaration as well.
            Self::PartialSignature(operand) => {
                operand == range
                    && matches!(diagnostic, "invalid-argument-type" | "invalid-return-type")
            }
            Self::RuntimeOverload(name) => diagnostic == "invalid-overload" && name == range,
            Self::DictDeletion(target) => diagnostic == "not-subscriptable" && target == range,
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
            Self::CheckedIteration(value) => diagnostic == "not-iterable" && value == range,
            Self::MissingArgument(call) => diagnostic == "missing-argument" && call == range,
            Self::BuiltinImport(name) | Self::CaughtImport(name) => {
                diagnostic == "unresolved-import" && name == range
            }
            Self::ArgumentType(arg) => diagnostic == "invalid-argument-type" && arg == range,
            Self::BuiltinAttribute(name) => diagnostic == "unresolved-attribute" && name == range,
            Self::ExcessArgument(arg) => {
                diagnostic == "too-many-positional-arguments" && arg == range
            }
        }
    }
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
    declines: Vec<TextRange>,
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
        let annotation = function.returns()?;
        let expected = annotation_type(db, &model, annotation);
        explicit_returns(function).into_iter().find_map(|ret| {
            let site = ret.range();
            if !dead.iter().any(|r| r.range.contains_range(site))
                || skipped.iter().any(|r| r.contains_range(site))
                || index.is_in_type_checking_block(scope, site)
            {
                return None;
            }
            let value = ret.value();
            let operand = value.map_or(site, |node| node.range());
            // The nominal second operand can make a checked NotImplemented
            // branch unreachable. Use the same expression proof as exact
            // return checking. Other dormant returns still own their errors.
            if declines.contains(&operand) {
                return None;
            }
            let actual = match value {
                Some(value) => value.inferred_type(&model)?,
                None => ty_python_semantic::types::Type::none(db, &model.program_environment()),
            };
            let mut error =
                Session::scalar_contract_error(&model, expected?, &operand, actual, || false)?;
            error.annotate(type_declaration(
                file,
                annotation,
                "return type declared here",
            ));
            Some(render(&error, &(db as &dyn ruff_db::Db)))
        })
    })
}

/// A file check can start at the last field read in the entry module. For
/// stores like `self.b = self.a + 1` this recursively requests every preceding
/// field. Let ty check constructor bodies in definition order first so each
/// lookup reuses the previous RHS. The file check still owns all diagnostics.
#[salsa::tracked]
fn infer_constructor_scopes(db: &dyn Db, file: File, start: usize, end: usize) {
    struct Constructors<'db>(SemanticModel<'db>);
    impl<'a> Visitor<'a> for Constructors<'_> {
        fn visit_stmt(&mut self, stmt: Stmt<'a>) {
            if let ruff_python_ast::StmtKind::FunctionDef(function) = stmt.classify() {
                if function.name().as_str() == "__init__"
                    && let Some(store) = function
                        .body()
                        .iter()
                        .filter_map(Stmt::as_assign_stmt)
                        .find(|store| {
                            ruff_python_ast::helpers::any_over_expr(
                                store.value(),
                                &Expr::is_attribute_expr,
                            )
                        })
                {
                    // An expression type query checks its entire enclosing scope.
                    store.value().inferred_type(&self.0);
                }
                return;
            }
            walk_stmt(self, stmt.classify());
        }
        fn visit_expr(&mut self, _: Expr<'a>) {}
    }
    let source = db.program_file(file);
    let parsed = ruff_db::parsed::parsed_module(db, source.python_file(db)).load(db);
    Constructors(SemanticModel::new(db, source))
        .visit_body(parsed.syntax().body().slice(start..end));
}

/// Fixed diagnostics and declaration diagnostics share one ty query and
/// independently filter its results. Signature edits need not rerun ty on
/// importers that did not read the changed declaration.
#[salsa::tracked(returns(ref))]
fn source_diagnostics(db: &dyn Db, file: File) -> Vec<Diagnostic> {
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
fn file_errors<'db>(db: &'db dyn Db, checked: CheckedFile<'db>) -> Vec<CheckedError> {
    let file = checked.file(db);
    let checks = checked.checks(db);
    let parse =
        || ruff_db::parsed::parsed_module(db, db.program_file(file).python_file(db)).load(db);
    let skipped = checked.skipped(db);
    let overloads = checked.overloads(db);
    source_diagnostics(db, file)
        .iter()
        .filter(|diagnostic| {
            // Python must be able to compile the entire module, including
            // function bodies and profile branches we won't lower.
            if diagnostic.id() == DiagnosticId::InvalidSyntax {
                return checks == FileChecks::Full;
            }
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
            let check_argument = match checks {
                FileChecks::Full => {
                    matches!(rule, "too-many-positional-arguments" | "missing-argument")
                }
                FileChecks::DeclaredSignatures => is_call_shape_rule(rule),
            };
            diagnostic.severity() >= Severity::Error
                && !correlated_calls::explains(db, file, diagnostic)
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
                        use ruff_python_ast::{AnyNode, find_node::covering_node};
                        let parsed = ruff_db::parsed::parsed_module(
                            db,
                            db.program_file(owner).python_file(db),
                        )
                        .load(db);
                        let nodes = covering_node(parsed.syntax().into(), range);
                        nodes.ancestors().find_map(|node| match node.classify() {
                            AnyNode::Parameter(parameter) if parameter.annotation().is_some() => {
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
    use ruff_python_ast::find_node::covering_node;
    use ty_python_semantic::types::ide_support::{ImportAliasResolution, definitions_for_name};

    let source = db.program_file(file);
    let parsed = ruff_db::parsed::parsed_module(db, source.python_file(db)).load(db);
    let nodes = covering_node(parsed.syntax().into(), range);
    let Some(from) = nodes
        .ancestors()
        .find_map(ruff_python_ast::SyntaxNode::as_stmt_import_from)
    else {
        return false;
    };
    let index = ty_python_core::semantic_index(db, source);
    let model = SemanticModel::new(db, source);
    from.names().iter().any(|alias| {
        if range != alias.range() && range != from.module().map_or(from.range(), |m| m.range()) {
            return false;
        }
        let Some(import) = index.try_definition(db, alias) else {
            return false;
        };
        let scope = import.file_scope(db);
        if !index.is_in_type_checking_block(scope, alias.range()) {
            return false;
        }
        let local = alias.asname().unwrap_or(alias.name());
        let mut uses = |model: &SemanticModel<'_>, operand: Expr<'_>| {
            let Some(name) = operand.as_name_expr().filter(|n| n.id() == local.id()) else {
                return false;
            };
            if let Some(def) = bindings::binding_at_use(db, file, &operand) {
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
                    name.id(),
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
                && f.parameters()
                    .iter()
                    .filter_map(|p| p.annotation())
                    .chain(f.returns())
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
    use ruff_python_ast::{AnyNode, find_node::covering_node};

    let nodes = covering_node(parsed.syntax().into(), range);
    let mut ancestors = nodes.ancestors();
    let assignment = ancestors.find_map(|node| match node.classify() {
        AnyNode::StmtAnnAssign(assignment) => Some(assignment),
        _ => None,
    })?;
    let value = assignment.value()?;
    let comprehension = matches!(value.classify(), ruff_python_ast::ExprKind::ListComp(_));
    if !assignment.target().is_name_expr()
        || value.range() != range
        || !(comprehension
            || matches!(
                value.classify(),
                ruff_python_ast::ExprKind::NumberLiteral(_)
                    | ruff_python_ast::ExprKind::BooleanLiteral(_)
                    | ruff_python_ast::ExprKind::StringLiteral(_)
                    | ruff_python_ast::ExprKind::BytesLiteral(_)
            ))
    {
        return None;
    }
    // A metaclass can interpret annotated class attributes as schema fields.
    if ancestors
        .find(|node| {
            matches!(
                node.classify(),
                AnyNode::StmtFunctionDef(_) | AnyNode::StmtClassDef(_)
            )
        })
        .is_some_and(|node| matches!(node.classify(), AnyNode::StmtClassDef(_)))
    {
        return None;
    }
    let model = SemanticModel::new(db, db.program_file(file));
    let declared = annotation_type(db, &model, assignment.annotation())?;
    (comprehension || concrete_scalar(db, &model.program_environment(), declared))
        .then(|| assignment.annotation().range())
}

fn annotation_type<'db>(
    db: &'db dyn Db,
    model: &SemanticModel<'db>,
    annotation: Expr<'_>,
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
        Expr<'_>,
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
    let expression = node.node(&parsed).value();
    let value = expression.inferred_type(&model)?;
    // A malformed cycle may recover a scalar during expansion. Keep its declared RHS authoritative.
    if !matches!(value, Type::TypeAlias(_)) && value != alias.value_type(db) {
        return None;
    }
    Some(visit(definition, &model, expression, value))
}

/// Storage equality cannot prove a nominal brand or a literal value.
fn native_annotation(db: &dyn Db, file: File, range: TextRange, result: bool) -> bool {
    use ruff_python_ast::{AnyNode, find_node::covering_node};
    use ty_python_semantic::types::Type;

    let program = db.program_file(file);
    let parsed = ruff_db::parsed::parsed_module(db, program.python_file(db)).load(db);
    let nodes = covering_node(parsed.syntax().into(), range);
    let annotation = nodes.ancestors().find_map(|node| match node.classify() {
        AnyNode::StmtFunctionDef(function) if result => function.returns(),
        AnyNode::Parameter(parameter) if !result => parameter.annotation(),
        AnyNode::StmtAnnAssign(stmt) if !result => Some(stmt.annotation()),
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
    use ruff_python_ast::{AnyNode, find_node::covering_node};

    let program = db.program_file(file);
    let parsed = ruff_db::parsed::parsed_module(db, program.python_file(db)).load(db);
    let nodes = covering_node(parsed.syntax().into(), range);
    let Some(annotation) = nodes.ancestors().find_map(|node| match node.classify() {
        AnyNode::Parameter(parameter) => parameter.annotation(),
        AnyNode::StmtAnnAssign(assignment) => Some(assignment.annotation()),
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
    annotation: Expr<'_>,
    visit: &mut dyn FnMut(&SemanticModel<'db>, Expr<'_>) -> bool,
) -> bool {
    ruff_python_ast::helpers::any_over_expr(annotation, |operand| {
        if let ruff_python_ast::ExprKind::StringLiteral(text) = operand.classify() {
            return model
                .enter_string_annotation(text)
                .is_some_and(|(parsed, inner)| {
                    any_annotation_operand(&inner, parsed.syntax().body(), visit)
                });
        }
        visit(model, operand)
    })
}

fn contains_source_class<'db>(
    db: &'db dyn Db,
    model: &SemanticModel<'db>,
    annotation: Expr<'_>,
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
        if !matches!(
            operand.classify(),
            ruff_python_ast::ExprKind::Name(_) | ruff_python_ast::ExprKind::Attribute(_)
        ) {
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
    use ruff_python_ast::{AnyNode, find_node::covering_node};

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
        .find_map(|node| match node.classify() {
            AnyNode::StmtAssign(statement) if assignment => {
                Some(statement.targets().iter().any(|target| {
                    if range != target.range()
                        && range != statement.range()
                        && range != statement.value().range()
                    {
                        return false;
                    }
                    let place = match target.classify() {
                        ruff_python_ast::ExprKind::Attribute(_) => target,
                        ruff_python_ast::ExprKind::Subscript(item) => item.value(),
                        _ => return false,
                    };
                    declared_nominal_place(db, &model, place, class_files)
                }))
            }
            AnyNode::ExprCall(call)
                if !assignment && call.arguments().range().contains_range(range) =>
            {
                Some(call.func().as_attribute_expr().is_some_and(|method| {
                    declared_nominal_place(db, &model, method.value(), class_files)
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
    receiver: Expr<'_>,
    class_files: &[File],
) -> bool {
    let source_class = |file, annotation: Expr<'_>| {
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
            DefinitionKind::Parameter(parameter) => parameter.node(&parsed).annotation(),
            _ => None,
        };
        annotation.is_some_and(|annotation| source_class(source, annotation))
    };
    if let ruff_python_ast::ExprKind::Attribute(attribute) = receiver.classify() {
        return ty_python_semantic::definitions_for_attribute(model, attribute)
            .iter()
            .any(|declaration| {
                let ty_python_semantic::ResolvedDefinition::Definition(definition) = declaration
                else {
                    return false;
                };
                if let Some(accessor) = property_accessor(db, *definition, attribute.ctx())
                    && let ty_python_core::definition::DefinitionKind::Function(function) =
                        accessor.kind(db)
                {
                    let source = db.program_file(accessor.file(db));
                    let parsed =
                        ruff_db::parsed::parsed_module(db, source.python_file(db)).load(db);
                    let function = function.node(&parsed);
                    let annotation = match attribute.ctx() {
                        ruff_python_ast::ExprContext::Load => function.returns(),
                        ruff_python_ast::ExprContext::Store => function
                            .parameters()
                            .iter_positionals()
                            .take_while(|p| p.is_positional_only())
                            .chain(function.parameters().iter_positional_or_keyword())
                            .nth(1)
                            .or(function.parameters().first_vararg())
                            .and_then(|parameter| parameter.annotation()),
                        _ => None,
                    };
                    return annotation.is_some_and(|annotation| source_class(source, annotation));
                }
                declared(*definition)
            });
    }
    let program = model.program_file();
    let index = ty_python_core::semantic_index(db, program);
    let Some(scope) = index.try_expression_scope_id(&receiver) else {
        return false;
    };
    let Some(use_id) = index.try_expression_use_id(receiver) else {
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
    function: ruff_python_ast::StmtFunctionDef<'_>,
) -> Vec<ruff_python_ast::StmtReturn<'_>> {
    use ruff_python_ast::statement_visitor::StatementVisitor;
    let mut exits = ruff_python_ast::helpers::ReturnStatementVisitor::default();
    exits.visit_body(function.body());
    exits.returns
}

/// A typed constructor field can hold a weak proxy to its declared record.
fn weak_proxy_field(db: &dyn Db, file: File, range: TextRange) -> bool {
    use ruff_python_ast::{AnyNode, find_node::covering_node};
    use ty_python_semantic::types::Type;
    let program = db.program_file(file);
    let parsed = ruff_db::parsed::parsed_module(db, program.python_file(db)).load(db);
    if !parsed.syntax().range().contains_range(range) {
        return false;
    }
    let nodes = covering_node(parsed.syntax().into(), range);
    let mut parents = nodes.ancestors();
    let Some(field) = parents.find_map(|node| match node.classify() {
        AnyNode::StmtAnnAssign(field) => Some(field),
        _ => None,
    }) else {
        return false;
    };
    let Some(ruff_python_ast::ExprKind::Call(call)) = field.value().map(|node| node.classify())
    else {
        return false;
    };
    let model = SemanticModel::new(db, program);
    let Some(expected @ Type::NominalInstance(_)) = annotation_type(db, &model, field.annotation())
    else {
        return false;
    };
    call.range() == range
        && field.target().is_attribute_expr()
        && parents.find_map(|node| match node.classify() {
            AnyNode::StmtFunctionDef(f) => Some(f.name().as_str()),
            _ => None,
        }) == Some("__init__")
        && resolves_to_stdlib_function(&model, call.func(), "_weakref", "proxy")
        && call
            .arguments()
            .args()
            .first()
            .and_then(|arg| arg.inferred_type(&model))
            == Some(expected)
}

/// Typeshed describes sys.builtin_module_names as Sequence[str]. The sealed
/// provider supplies a tuple. Narrow only a diagnostic on that exact export.
fn returns_builtin_module_names(db: &dyn Db, file: File, range: TextRange) -> bool {
    use ruff_python_ast::{AnyNode, find_node::covering_node};
    use ty_python_semantic::types::{KnownClass, Type};
    let program = db.program_file(file);
    let parsed = ruff_db::parsed::parsed_module(db, program.python_file(db)).load(db);
    if !parsed.syntax().range().contains_range(range) {
        return false;
    }
    let nodes = covering_node(parsed.syntax().into(), range);
    let mut parents = nodes.ancestors();
    let Some(value) = parents.find_map(|node| match node.classify() {
        AnyNode::StmtReturn(ret) => ret.value().filter(|v| v.range() == range),
        _ => None,
    }) else {
        return false;
    };
    let model = SemanticModel::new(db, program);
    let provider = match value.classify() {
        ruff_python_ast::ExprKind::Attribute(a) if a.attr().as_str() == "builtin_module_names" => {
            match a.value().inferred_type(&model) {
                Some(Type::ModuleLiteral(m)) => m.module(db).file(db),
                _ => None,
            }
        }
        ruff_python_ast::ExprKind::Name(name) => {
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
    let Some(function) = parents.find_map(|node| match node.classify() {
        AnyNode::StmtFunctionDef(f) => Some(f),
        _ => None,
    }) else {
        return false;
    };
    let env = model.program_environment();
    let tuple = Type::homogeneous_tuple(db, &env, KnownClass::Str.to_instance(db, &env));
    function
        .returns()
        .and_then(|annotation| annotation_type(db, &model, annotation))
        == Some(tuple)
}

/// Resolve an explicit return, or the annotation where ty reports a bottom
/// function's implicit return, to its original scope.
fn return_scope(db: &dyn Db, file: File, range: TextRange) -> Option<FileScopeId> {
    use ruff_python_ast::{AnyNode, find_node::covering_node};
    use ty_python_core::scope::NodeWithScopeRef;

    let program = db.program_file(file);
    let parsed = ruff_db::parsed::parsed_module(db, program.python_file(db)).load(db);
    let body = parsed.suite();
    let stmt = body.get(body.partition_point(|stmt| stmt.end() <= range.start()))?;
    if !stmt.range().contains_range(range) {
        return None;
    }
    let nodes = covering_node(stmt.into(), range);
    let mut explicit = false;
    let function = nodes.ancestors().find_map(|node| match node.classify() {
        AnyNode::StmtReturn(_) => {
            explicit = true;
            None
        }
        AnyNode::StmtFunctionDef(function) => Some(function),
        _ => None,
    })?;
    if !explicit {
        let annotation = function.returns()?;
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
fn runtime_argument(db: &dyn Db, checked: CheckedFile<'_>, range: TextRange, rule: &str) -> bool {
    use ruff_python_ast::{AnyNode, find_node::covering_node};
    let checks = checked.checks(db);
    let file = db.program_file(checked.file(db));
    let parsed = ruff_db::parsed::parsed_module(db, file.python_file(db)).load(db);
    let root = parsed.syntax();
    let local_calls = checks == FileChecks::DeclaredSignatures;
    if !root.range().contains_range(range) {
        return local_calls;
    }
    let nodes = covering_node(root.into(), range);
    // ty points to the entire call for missing arguments and overload mismatches.
    // An excess argument can itself be a call, in which case its parent owns the error.
    let whole_call = matches!(rule, "missing-argument" | "no-matching-overload");
    let Some(call) = nodes.ancestors().find_map(|node| {
        let AnyNode::ExprCall(call) = node.classify() else {
            return None;
        };
        let owns_range = if whole_call {
            call.range() == range
        } else {
            call.arguments().range().contains_range(range)
        };
        owns_range.then_some(call)
    }) else {
        return local_calls;
    };
    if rule == "no-matching-overload"
        && checked.first_party(db)
        && crate::frontend::literal_replace_mismatch(call)
    {
        return false;
    }
    let model = SemanticModel::new(db, file);
    let callee = std::cell::LazyCell::new(|| call.func().inferred_type(&model));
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
        call.func().as_name_expr().and_then(|name| {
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
        && changed_module_binding(db, &model, call.func(), definition)
    {
        return true;
    }
    if let Some(declarations) = declarations {
        if call.arguments().args().iter().any(Expr::is_starred_expr)
            || call
                .arguments()
                .keywords()
                .iter()
                .any(|keyword| keyword.arg().is_none())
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
    true
}

fn resolves_to_stdlib_function(
    model: &SemanticModel<'_>,
    expression: Expr<'_>,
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
        (f.name().as_str() == name).then_some(())
    })
    .is_some()
}

fn select_stdlib_function<'db, T>(
    model: &SemanticModel<'db>,
    ty: ty_python_semantic::types::Type<'db>,
    owner: &str,
    select: impl FnOnce(ruff_python_ast::StmtFunctionDef<'_>) -> Option<T>,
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

/// A context manager wraps a suspended generator. Its preserved annotation
/// does not describe the generator object constructed by the raw call.
fn contextmanager_annotation(db: &dyn Db, file: File, range: TextRange) -> bool {
    use ruff_python_ast::{AnyNode, find_node::covering_node};
    use ty_python_core::scope::NodeWithScopeRef;
    let program = db.program_file(file);
    let parsed = ruff_db::parsed::parsed_module(db, program.python_file(db)).load(db);
    let root = parsed.syntax();
    if !root.range().contains_range(range) {
        return false;
    }
    let nodes = covering_node(root.into(), range);
    let Some(function) = nodes.ancestors().find_map(|node| match node.classify() {
        AnyNode::StmtFunctionDef(f) => Some(f),
        _ => None,
    }) else {
        return false;
    };
    if function.is_async() || !function.returns().is_some_and(|a| a.range() == range) {
        return false;
    }
    let Some(decorator) = function.decorator_list().last() else {
        return false;
    };
    let index = ty_python_core::semantic_index(db, program);
    index
        .node_scope(NodeWithScopeRef::Function(function))
        .is_generator_function(index)
        && resolves_to_stdlib_function(
            &SemanticModel::new(db, program),
            decorator.expression(),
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
    call: ExprCall<'_>,
    callee: ty_python_semantic::types::Type<'db>,
    range: TextRange,
    rule: &str,
) -> bool {
    use ty_python_semantic::types::{KnownClass, KnownInstanceType, Type};
    // An excess positional argument can itself be a call. Only its recipient binds it.
    if rule == "too-many-positional-arguments"
        && !call
            .arguments()
            .args()
            .iter()
            .any(|arg| arg.range() == range)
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
        "missing-argument" => call.arguments().args().is_empty() && call.range() == range,
        "too-many-positional-arguments" => call
            .arguments()
            .args()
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
    diagnostics: Option<CachedSession>,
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
            for (module, &file) in graph.modules.iter_mut().zip(&hints.session.files) {
                module.parsed = hints.session.parsed(file);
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

    fn fixed_session(
        &mut self,
        fresh: &mut Session,
        inputs: &crate::SourceInputs,
    ) -> Result<&Session, String> {
        if let Some(cached) = &mut self.diagnostics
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
            self.diagnostics = Some(CachedSession::new(session, inputs));
        }
        let Some(cached) = &self.diagnostics else {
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
    fn visit_stmt(&mut self, stmt: Stmt<'a>) {
        match stmt.classify() {
            ruff_python_ast::StmtKind::Break(_) | ruff_python_ast::StmtKind::Continue(_) => {
                self.count += 1;
                self.last = self.last.max(stmt.end());
            }
            // A transfer in a nested loop's else belongs to the outer loop.
            ruff_python_ast::StmtKind::For(node) => self.visit_body(node.orelse()),
            ruff_python_ast::StmtKind::While(node) => self.visit_body(node.orelse()),
            ruff_python_ast::StmtKind::FunctionDef(_) | ruff_python_ast::StmtKind::ClassDef(_) => {}
            _ => walk_stmt(self, stmt.classify()),
        }
    }

    fn visit_expr(&mut self, _expr: Expr<'a>) {}
}

/// Check code-scope restrictions shared by typed and object compilation.
pub(crate) fn check_scope_syntax(
    source: &str,
    module: ruff_python_ast::ModModule<'_>,
    bindings: Option<&mut std::collections::BTreeSet<String>>,
) -> Result<(), String> {
    if let Some(range) = imre_ast::check_import_scopes(module.body(), bindings) {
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
    fn visit_stmt(&mut self, stmt: Stmt<'a>) {
        if self.error.is_some() {
            return;
        }
        // ty saves a copy of the current scope's flow state for each case.
        // Tokens through the last case conservatively bound prior places,
        // including bindings introduced inside the match.
        if let ruff_python_ast::StmtKind::Match(node) = stmt.classify()
            && self.exceeds_flow_work(node.end(), node.cases().len(), MAX_MATCH_FLOW_WORK)
        {
            self.error = Some("Imre: match statement exceeds the flow analysis limit".into());
            return;
        }
        let loop_body = match stmt.classify() {
            ruff_python_ast::StmtKind::For(node) => Some(&node.body()),
            ruff_python_ast::StmtKind::While(node) => Some(&node.body()),
            _ => None,
        };
        if let Some(body) = loop_body {
            let mut transfers = LoopTransfers::default();
            transfers.visit_body(*body);
            if self.exceeds_flow_work(transfers.last, transfers.count, MAX_LOOP_FLOW_WORK) {
                self.error = Some("Imre: loop transfers exceed the flow analysis limit".into());
                return;
            }
        }
        let outer = self.scope_start;
        if matches!(
            stmt.classify(),
            ruff_python_ast::StmtKind::FunctionDef(_) | ruff_python_ast::StmtKind::ClassDef(_)
        ) {
            self.scope_start = stmt.start();
        }
        if let ruff_python_ast::StmtKind::With(scope) = stmt.classify() {
            // Each manager contributes a protected scope, including managers
            // that share one statement.
            self.active_managers += scope.items().len();
            if self.active_managers > MAX_WITH_DEPTH {
                self.error = Some(format!(
                    "Imre: context manager nesting exceeds {MAX_WITH_DEPTH} levels"
                ));
            } else {
                self.visit_body(scope.body());
            }
            self.active_managers -= scope.items().len();
        } else {
            walk_stmt(self, stmt.classify());
        }
        self.scope_start = outer;
    }

    fn visit_expr(&mut self, _expr: Expr<'a>) {}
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

fn syntax_error(file: Span, tokens: &Tokens, error: &ruff_python_parser::ParseError) -> Diagnostic {
    use TokenKind::{Lbrace, Lpar, Lsqb, Rbrace, Rpar, Rsqb};
    use ruff_python_parser::{LexicalErrorType, ParseErrorType};

    let message = format!("SyntaxError: {}", error.error);
    match error.error {
        ParseErrorType::ExpectedToken {
            expected: TokenKind::Colon,
            found: TokenKind::Newline | TokenKind::EndOfFile,
        } => {
            // Insert before trailing whitespace or a comment, not at the newline.
            if let Some(last) = tokens.iter().rev().find(|t| {
                t.end() <= error.location.start() && !t.kind().is_trivia() && !t.range().is_empty()
            }) {
                return phase::diagnostic(
                    message,
                    Annotation::primary(file.with_range(TextRange::empty(last.end())))
                        .message("insert `:` here"),
                );
            }
        }
        ParseErrorType::Lexical(LexicalErrorType::Eof) => {
            // The lexer reports EOF on an empty line. Point to the unmatched opener.
            let mut depth = 0;
            for token in tokens.iter().rev() {
                let close = match token.kind() {
                    Rbrace | Rpar | Rsqb => {
                        depth += 1;
                        continue;
                    }
                    Lbrace => Rbrace,
                    Lpar => Rpar,
                    Lsqb => Rsqb,
                    _ => continue,
                };
                if depth == 0 {
                    return phase::diagnostic(
                        format!("SyntaxError: unclosed {}", token.kind()),
                        Annotation::primary(file.with_range(token.range()))
                            .message(format!("missing closing {close}")),
                    );
                }
                depth -= 1;
            }
        }
        _ => {}
    }
    phase::at(file.with_range(error.location), message)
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
        program_file(self, file)
    }

    /// ty only reads this as pytest's conftest cutoff. Keep the previous pin's
    /// cutoff: the shortest first-party search root containing the file. A file
    /// outside every root is its own cutoff, so no conftest is collected for it.
    fn project_root(&self, file: File) -> &SystemPath {
        let path = file.path(self).as_system_path();
        path.and_then(|path| {
            ProgramConfig::get(self)
                .settings(self)
                .search_paths
                .first_party_roots()
                .filter(|root| path.starts_with(*root))
                .min_by_key(|root| root.components().count())
        })
        .or(path)
        .unwrap_or(SystemPath::new("/"))
    }

    fn python_version_with_source(&self, _file: File) -> &PythonVersionWithSource {
        &ProgramConfig::get(self).settings(self).python_version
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
