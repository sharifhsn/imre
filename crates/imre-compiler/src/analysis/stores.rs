//! Select native storage for source bindings and recover their written type contracts.

use ruff_python_ast::AstNode;
use std::collections::{HashMap, HashSet};

use super::{
    NameLookup, Session, annotation_type, concrete_scalar, contract_initializer, is_builtin_name,
    name_lookup, resolved_name_definition, scalar_contracts::type_declaration, with_alias_value,
};
use ruff_db::diagnostic::Diagnostic;
use ruff_db::{files::File, parsed::ParsedModuleRef};
use ruff_python_ast::{AnyNode, Expr, ExprSubscript, find_node::covering_node, name::Name};
use ruff_text_size::{Ranged, TextRange, TextSize};
use ty_python_core::{
    SemanticIndex,
    definition::{Definition, DefinitionKind},
    scope::{FileScopeId, NodeWithScopeKind, ScopeKind},
    symbol::ScopedSymbolId,
};
use ty_python_semantic::{
    Db, HasType, ResolvedDefinition, SemanticModel,
    types::{KnownClass, SpecialFormType, Type, ide_support::ImportAliasResolution},
};

#[derive(Clone, Copy)]
pub(super) struct Store<'db, 'a> {
    binding: Option<Definition<'db>>,
    pub(super) target: Expr<'a>,
    /// An augmented store writes the operator's result. Only ty knows its type.
    pub(super) value: Option<Expr<'a>>,
}

pub(super) fn for_each_store<'db, 'a>(
    db: &'db dyn ty_python_core::Db,
    index: &SemanticIndex<'db>,
    node: AnyNode<'a>,
    mut visit: impl FnMut(Store<'db, 'a>),
) {
    match node {
        AnyNode::StmtAnnAssign(a) if a.value().is_some() => visit(Store {
            binding: index.try_definition(db, a),
            target: a.target(),
            value: a.value(),
        }),
        AnyNode::StmtAssign(a) => {
            for target in a.targets() {
                assigned(db, index, target, a.value(), &mut visit);
            }
        }
        AnyNode::StmtFor(a) => assigned(db, index, a.target(), a.target(), &mut visit),
        AnyNode::StmtAugAssign(a) => visit(Store {
            binding: index.try_definition(db, a),
            target: a.target(),
            value: None,
        }),
        AnyNode::ExprNamed(a) => visit(Store {
            binding: index.try_definition(db, a),
            target: a.target(),
            value: Some(a.value()),
        }),
        _ => {}
    }
}

/// ty records the unpacked value type on each leaf target, even for a
/// nonliteral RHS. Avoid comparing the whole iterable to one binding.
fn assigned<'db, 'a>(
    db: &'db dyn ty_python_core::Db,
    index: &SemanticIndex<'db>,
    target: Expr<'a>,
    value: Expr<'a>,
    visit: &mut impl FnMut(Store<'db, 'a>),
) {
    if let Some(elts) = target.as_list_or_tuple_elements() {
        for leaf in elts {
            assigned(db, index, leaf, leaf, visit);
        }
        return;
    }
    match target.classify() {
        ruff_python_ast::ExprKind::Starred(star) => {
            assigned(db, index, star.value(), star.value(), visit)
        }
        _ => visit(Store {
            binding: index
                .try_definitions(db, target.syntax_node())
                .and_then(|defs| unique(defs.iter().copied())),
            target,
            value: Some(value),
        }),
    }
}

fn unique<T>(mut values: impl Iterator<Item = T>) -> Option<T> {
    values.next().filter(|_| values.next().is_none())
}

/// A write in this scope uses its reaching declaration. A deferred write
/// through global or nonlocal needs a unique declaration in the owning scope.
pub(super) fn reaching_declaration<'db>(
    db: &'db dyn Db,
    binding: Definition<'db>,
) -> Option<Definition<'db>> {
    let file = binding.file(db);
    let index = ty_python_core::semantic_index(db, db.program_file(file));
    let scope = binding.file_scope(db);
    let symbol = index
        .place_table(scope)
        .symbol(binding.place(db).as_symbol()?);
    let owner = if !scope.is_global() && symbol.is_global() {
        let global = FileScopeId::global();
        Some((global, index.place_table(global).symbol_id(symbol.name())?))
    } else if symbol.is_nonlocal() {
        // A closer unannotated local or parameter also owns the cell.
        let mut parents = index.ancestor_scopes(scope).skip(1);
        loop {
            let (id, outer) = parents.next()?;
            if outer.kind() == ScopeKind::Class && implicit_cell(symbol.name()) {
                return None;
            }
            if !outer.kind().is_function_like() {
                continue;
            }
            let table = index.place_table(id);
            let Some(place) = table.symbol_id(symbol.name()) else {
                continue;
            };
            let entry = table.symbol(place);
            if entry.is_global() {
                return None;
            }
            if entry.is_local() {
                break Some((id, place));
            }
        }
    } else {
        None
    };
    let mut declarations = if let Some((outer, id)) = owner {
        let definitions = index.use_def_map(db, outer);
        // The write may run before or after a redeclaration. Never select
        // the final annotation alone when an earlier one could apply.
        if definitions
            .reachable_symbol_declarations(id)
            .filter_map(|d| d.declaration.definition())
            .nth(1)
            .is_some()
        {
            return None;
        }
        definitions.end_of_scope_symbol_declarations(id)
    } else {
        index
            .use_def_map(db, scope)
            .declarations_at_binding(binding)
    };
    let declaration = declarations.next()?.declaration.definition()?;
    if declarations.next().is_some() || declaration.file(db) != file {
        return None;
    }
    Some(declaration)
}

fn declaration<'db>(
    model: &SemanticModel<'db>,
    target: Expr<'_>,
    binding: Option<Definition<'db>>,
) -> Option<Definition<'db>> {
    let db = model.db();
    let index = ty_python_core::semantic_index(db, model.program_file());
    let scope = index.try_expression_scope_id(&target)?;
    if index.is_in_type_checking_block(scope, target.range()) {
        return None;
    }
    // A base, metaclass or decorator can give a field declaration a different
    // meaning. A plain class namespace follows the ordinary store rules.
    if let NodeWithScopeKind::Class(class) = index.scope(scope).node() {
        let parsed =
            ruff_db::parsed::parsed_module(db, model.program_file().python_file(db)).load(db);
        let class = class.node(&parsed);
        if class.arguments().is_some()
            || !class.decorator_list().is_empty()
            || class.type_params().is_some()
        {
            return None;
        }
    }
    if let Some(binding) = binding
        && matches!(binding.kind(db), DefinitionKind::AnnotatedAssignment(_))
    {
        return Some(binding);
    }
    match target.classify() {
        ruff_python_ast::ExprKind::Name(name) => {
            let binding = binding.or_else(|| {
                resolved_name_definition(model, name, ImportAliasResolution::ResolveAliases)
            })?;
            if matches!(
                binding.kind(db),
                DefinitionKind::AnnotatedAssignment(_) | DefinitionKind::Parameter(_)
            ) {
                return Some(binding);
            }
            reaching_declaration(db, binding)
        }
        ruff_python_ast::ExprKind::Attribute(attr) => {
            // An annotated member of one arm cannot speak for a different
            // receiver whose field is unannotated.
            if matches!(attr.value().inferred_type(model)?, Type::Union(_)) {
                return None;
            }
            let defs = ty_python_semantic::definitions_for_attribute(model, attr);
            unique(defs.iter().filter_map(|d| match d {
                ResolvedDefinition::Definition(d)
                    if matches!(d.kind(db), DefinitionKind::AnnotatedAssignment(_)) =>
                {
                    Some(*d)
                }
                _ => None,
            }))
        }
        ruff_python_ast::ExprKind::Subscript(sub) => declaration(model, sub.value(), None),
        _ => None,
    }
}

/// A rest annotation describes one element of the fresh tuple or
/// dictionary. The local binding itself has the container's type.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Contract {
    Whole,
    Positional,
    Keyword,
}

impl<'db> Store<'db, '_> {
    fn with_annotation<T>(
        self,
        model: &SemanticModel<'db>,
        files: &[File],
        check: impl FnOnce(&SemanticModel<'db>, Expr<'_>, Contract) -> Option<T>,
    ) -> Option<T> {
        let db = model.db();
        let def = declaration(model, self.target, self.binding)?;
        if def.file(db) != model.file() && !files.contains(&def.file(db)) {
            return None;
        }
        let parsed = ruff_db::parsed::parsed_module(db, def.python_file(db)).load(db);
        let (annotation, contract) = match def.kind(db) {
            DefinitionKind::AnnotatedAssignment(a) => (a.annotation(&parsed), Contract::Whole),
            DefinitionKind::Parameter(p) => {
                let parameter = p.node(&parsed);
                let contract = if parameter.is_kwarg() {
                    Contract::Keyword
                } else if parameter.is_vararg() {
                    Contract::Positional
                } else {
                    Contract::Whole
                };
                (parameter.annotation()?, contract)
            }
            _ => return None,
        };
        check(
            &SemanticModel::new(db, def.program_file(db)),
            annotation,
            contract,
        )
    }

    pub(super) fn error(self, model: &SemanticModel<'db>, files: &[File]) -> Option<Diagnostic> {
        let value = self.value?;
        self.with_annotation(model, files, |owner, annotation, contract| {
            let mut items = Vec::new();
            if !self.binding.is_some_and(|binding| {
                matches!(
                    binding.kind(model.db()),
                    DefinitionKind::AnnotatedAssignment(_)
                )
            }) {
                let mut target = self.target;
                while let ruff_python_ast::ExprKind::Subscript(sub) = target.classify() {
                    items.push(sub);
                    target = sub.value();
                }
            }
            contract_error(
                model,
                owner,
                annotation,
                value,
                &items,
                "type declared here",
                contract,
            )
        })
    }
}

/// Keep ty's assignability diagnostics only where the selected binding carries
/// a declaration. In particular, ty checks the computed result of augmented stores.
pub(super) fn assignment_declaration(
    db: &dyn Db,
    file: File,
    parsed: &ParsedModuleRef,
    range: TextRange,
    files: &[File],
) -> Option<(File, TextRange)> {
    if let Some(annotation) = contract_initializer(db, file, parsed, range) {
        return Some((file, annotation));
    }
    let source = db.program_file(file);
    let model = SemanticModel::new(db, source);
    let index = ty_python_core::semantic_index(db, source);
    let nodes = covering_node(parsed.syntax().into(), range);
    nodes.ancestors().find_map(|node| {
        let mut result = None;
        for_each_store(db, index, node.classify(), |store| {
            if range == node.range()
                || range == store.target.range()
                || store.value.is_some_and(|value| range == value.range())
            {
                // ty locates an invalid indexed write on the entire statement.
                // Keep the more precise key or value error when we have one.
                if store.target.is_subscript_expr() && store.error(&model, files).is_some() {
                    return;
                }
                result = result.or_else(|| {
                    store.with_annotation(&model, files, |owner, annotation, contract| {
                        // Preserve the existing exact scalar diagnostic for name reassignments.
                        let declared = annotation_type(db, owner, annotation)?;
                        if contract == Contract::Whole
                            && store.value.is_some()
                            && store.target.is_name_expr()
                            && concrete_scalar(db, &owner.program_environment(), declared)
                        {
                            return None;
                        }
                        Some((owner.file(), annotation.range()))
                    })
                });
            }
        });
        result
    })
}

/// ty can infer a display using its expected type (e.g. [True] as list[int]).
/// Project written builtin slots onto their operands before that widening. All
/// type resolution and scalar comparisons still use the same semantic models.
pub(super) fn display_operands<'a>(
    model: &SemanticModel<'_>,
    annotation: Expr<'a>,
    value: Expr<'a>,
) -> Option<Vec<(Expr<'a>, Expr<'a>)>> {
    let generic = annotation.as_subscript_expr()?;
    let class = match value.classify() {
        ruff_python_ast::ExprKind::List(_) => KnownClass::List,
        ruff_python_ast::ExprKind::Set(_) => KnownClass::Set,
        ruff_python_ast::ExprKind::Tuple(_) => KnownClass::Tuple,
        ruff_python_ast::ExprKind::Dict(_) => KnownClass::Dict,
        _ => return None,
    };
    let db = model.db();
    let env = model.program_environment();
    let origin = annotation_type(db, model, annotation)?.definition(db, &env)?;
    if class.to_subclass_of(db, &env).definition(db, &env)? != origin {
        return None;
    }
    let slots = imre_ast::ExpressionSequence::subscript(generic.slice());
    let (items, element) = match value.classify() {
        ruff_python_ast::ExprKind::List(list) => (list.elts(), slots.single()?),
        ruff_python_ast::ExprKind::Set(set) => (set.elts(), slots.single()?),
        ruff_python_ast::ExprKind::Tuple(tuple)
            if let Some([slot, ellipsis]) = slots.pair()
                && ellipsis.is_ellipsis_literal_expr() =>
        {
            (tuple.elts(), slot)
        }
        ruff_python_ast::ExprKind::Tuple(tuple)
            if slots.iter().len() == tuple.elts().len()
                && !tuple.elts().iter().any(|e| e.is_starred_expr()) =>
        {
            return Some(tuple.elts().iter().zip(slots.iter()).collect());
        }
        ruff_python_ast::ExprKind::Dict(dict) => {
            let [key, item] = slots.pair()?;
            let mut pairs = Vec::new();
            for entry in dict.items() {
                pairs.extend([(entry.key?, key), (entry.value, item)]);
            }
            return Some(pairs);
        }
        _ => return None,
    };
    Some(items.iter().map(|item| (item, element)).collect())
}

/// Contextual inference can widen a fresh container to its annotated type,
/// erasing distinctions such as bool versus int. Project the written element
/// contracts only for the resolved builtin containers, then check each operand
/// with the same scalar rule as a top-level store or return.
pub(super) fn value_error<'db>(
    model: &SemanticModel<'db>,
    owner: &SemanticModel<'db>,
    annotation: Expr<'_>,
    value: Expr<'_>,
    items: &[ExprSubscript<'_>],
    label: &'static str,
) -> Option<Diagnostic> {
    contract_error(
        model,
        owner,
        annotation,
        value,
        items,
        label,
        Contract::Whole,
    )
}

fn contract_error<'db>(
    model: &SemanticModel<'db>,
    owner: &SemanticModel<'db>,
    annotation: Expr<'_>,
    value: Expr<'_>,
    items: &[ExprSubscript<'_>],
    label: &'static str,
    contract: Contract,
) -> Option<Diagnostic> {
    let db = model.db();
    let env = owner.program_environment();
    // Joining the alternatives can erase a scalar distinction before it
    // reaches a declared destination (for example, True and 1 join to int).
    if let ruff_python_ast::ExprKind::If(branch) = value.classify() {
        let unreachable =
            ty_python_semantic::types::ide_support::unreachable_ranges(db, model.program_file());
        return [&branch.body(), &branch.orelse()]
            .into_iter()
            .filter(|arm| {
                !unreachable
                    .iter()
                    .any(|r| r.range.contains_range(arm.range()))
            })
            .find_map(|arm| {
                contract_error(model, owner, annotation, *arm, items, label, contract)
            });
    }
    if contract != Contract::Whole {
        // ty checks the whole container, key types and mutability. Project
        // the written annotation only onto values, before e.g. True widens
        // to int. For opts["key"][i] the first index consumes the pack.
        if let Some((_, tail)) = items.split_last() {
            return value_error(model, owner, annotation, value, tail, label);
        }
        let check = |item: Expr<'_>| value_error(model, owner, annotation, item, &[], label);
        return match (contract, value.classify()) {
            (Contract::Keyword, ruff_python_ast::ExprKind::Dict(d)) => d
                .items()
                .iter()
                .filter(|item| item.key.is_some())
                .find_map(|item| check(item.value)),
            (Contract::Keyword, ruff_python_ast::ExprKind::DictComp(c)) => check(c.value()),
            (Contract::Positional, ruff_python_ast::ExprKind::Tuple(t)) => t
                .elts()
                .iter()
                .filter(|item| !item.is_starred_expr())
                .find_map(check),
            _ => None,
        };
    }
    let expected = annotation_type(db, owner, annotation)?;
    if let Some(Type::TypeAlias(alias)) = annotation.inferred_type(owner) {
        return with_alias_value(db, &env, alias, |_, owner, rhs, _| {
            value_error(model, owner, rhs, value, items, "type declared here")
        })?;
    }
    if let ruff_python_ast::ExprKind::StringLiteral(text) = annotation.classify()
        && let Some((parsed, inner)) = owner.enter_string_annotation(text)
    {
        return value_error(model, &inner, parsed.syntax().body(), value, items, label);
    }
    // Check a nullable scalar only when the operand is known to be in
    // its non-null arm. Keep explicit scalar unions that ty simplified.
    let mut scalar = expected;
    let mut written = annotation;
    if let Type::Union(union) = expected
        && union.elements(db).iter().any(|ty| ty.is_none(db))
    {
        let mut arms = union.elements(db).iter().copied();
        scalar = arms.find(|ty| !ty.is_none(db))?;
        if arms.any(|ty| !ty.is_none(db))
            || !value
                .inferred_type(model)?
                .is_assignable_to(db, &env, scalar)
        {
            return None;
        }
        if let ruff_python_ast::ExprKind::Subscript(sub) = annotation.classify()
            && sub.value().inferred_type(owner)
                == Some(Type::SpecialForm(SpecialFormType::Optional))
        {
            written = sub.slice();
        }
    }
    if items.is_empty() && concrete_scalar(db, &env, scalar) {
        let actual = value.inferred_type(model)?;
        let mut error = Session::scalar_contract_error(model, scalar, &value, actual, || true)?;
        if Session::written_scalar_union_accepts(owner, written, actual) {
            return None;
        }
        error.annotate(type_declaration(owner.file(), written, label));
        return Some(error);
    }
    let ruff_python_ast::ExprKind::Subscript(sub) = annotation.classify() else {
        return None;
    };
    let class = expected.definition(db, &env)?;
    let builtin = |kind: KnownClass| {
        kind.to_subclass_of(db, &env).definition(db, &env).as_ref() == Some(&class)
    };
    let args = imre_ast::ExpressionSequence::subscript(sub.slice());
    let check = |annotation: Expr<'_>, value: Expr<'_>| {
        value_error(model, owner, annotation, value, &[], label)
    };
    if let Some((item, tail)) = items.split_last() {
        if item.slice().is_slice_expr() {
            // A slice assignment replaces a run of elements. A further
            // subscript projects a copy, so it cannot constrain this list.
            return if tail.is_empty() && builtin(KnownClass::List) {
                check(annotation, value)
            } else {
                None
            };
        }
        return match args {
            args if builtin(KnownClass::List) => {
                let element = args.single()?;
                let index_error = || {
                    let actual = item.slice().inferred_type(model)?;
                    let int = KnownClass::Int.to_instance(db, &env);
                    // Other index protocols are ty's responsibility.
                    if !tail.is_empty() || !actual.is_assignable_to(db, &env, int) {
                        return None;
                    }
                    Session::scalar_contract_error(model, int, &item.slice(), actual, || true)
                };
                let element_error = || value_error(model, owner, element, value, tail, label);
                // An unpacked target carries its projected type. Its index is
                // checked before that projection, unlike an explicit RHS.
                if value.range() == item.range() {
                    index_error().or_else(element_error)
                } else {
                    element_error().or_else(index_error)
                }
            }
            args if builtin(KnownClass::Dict) => {
                let [key, element] = args.pair()?;
                if tail.is_empty()
                    && let Some(error) = check(key, item.slice())
                {
                    return Some(error);
                }
                value_error(model, owner, element, value, tail, label)
            }
            _ => None,
        };
    }
    match value.classify() {
        ruff_python_ast::ExprKind::ListComp(comp) if builtin(KnownClass::List) => {
            check(args.single()?, comp.elt())
        }
        ruff_python_ast::ExprKind::SetComp(comp) if builtin(KnownClass::Set) => {
            check(args.single()?, comp.elt())
        }
        ruff_python_ast::ExprKind::DictComp(comp) if builtin(KnownClass::Dict) => {
            let [key, element] = args.pair()?;
            check(key, comp.key()?).or_else(|| check(element, comp.value()))
        }
        _ => display_operands(owner, annotation, value)?
            .into_iter()
            .filter(|(value, _)| !value.is_starred_expr())
            .find_map(|(value, annotation)| check(annotation, value)),
    }
}

pub(super) fn implicit_cell(name: &str) -> bool {
    matches!(
        name,
        "__class__" | "__classdict__" | "__conditional_annotations__"
    )
}

#[derive(Clone, Copy, Default, Eq, PartialEq, salsa::SalsaValue)]
pub(super) struct Uses {
    pub(super) implicit: bool,
    pub(super) shadowed: bool,
    pub(super) nested_write: bool,
    needs_slot: bool,
}

/// Find names with initial values and globals that must survive the entry script's frame.
#[salsa::tracked(returns(ref))]
pub(super) fn module_uses(db: &dyn Db, file: File) -> HashMap<Name, Uses> {
    let index = ty_python_core::semantic_index(db, db.program_file(file));
    let globals = index.place_table(FileScopeId::global());
    let mut result = HashMap::<Name, Uses>::new();
    for scope in index.scope_ids() {
        let scope = scope.file_scope_id(db);
        let table = index.place_table(scope);
        // A generator local to the script is consumed in its entry frame.
        // Only a separately lowered body needs longer-lived storage.
        let separate_body = separate_frame(index, scope);
        // An explicit global in a class body also writes outside the script's frame.
        let separate_writer = separate_body || index.scope(scope).kind().is_class();
        for symbol in table.symbols() {
            let implicit = is_builtin_name(symbol.name())
                || matches!(
                    symbol.name().as_str(),
                    "__package__" | "__doc__" | "__spec__"
                );
            let module_read = separate_body
                && symbol.is_used()
                && globals
                    .symbol_by_name(symbol.name())
                    .is_some_and(|s| s.is_bound())
                && name_lookup::lookup(index, scope, table.symbol_id(symbol.name()).unwrap())
                    != NameLookup::Slot;
            let nested_write = !scope.is_global() && symbol.is_global() && symbol.is_bound();
            if !implicit && !module_read && !nested_write {
                continue;
            }
            let uses = result.entry(symbol.name().clone()).or_default();
            uses.implicit = implicit;
            uses.shadowed |= symbol.is_bound() || symbol.is_declared();
            uses.nested_write |= nested_write;
            uses.needs_slot |= module_read || nested_write && separate_writer;
        }
    }
    result
}

fn separate_frame(index: &SemanticIndex<'_>, scope: FileScopeId) -> bool {
    index.ancestor_scopes(scope).any(|(_, s)| !s.is_eager())
}

fn source_bindings<'db>(
    db: &'db dyn Db,
    index: &'db SemanticIndex<'db>,
    scope: FileScopeId,
) -> impl Iterator<Item = (ScopedSymbolId, &'db DefinitionKind<'db>)> {
    index
        .use_def_map(db, scope)
        .definitions_with_usage()
        .filter_map(move |(_, def, _)| {
            let symbol = def.place(db).as_symbol()?;
            match def.kind(db) {
                DefinitionKind::LoopHeader(_) | DefinitionKind::NestedBindings(_) => None,
                kind => Some((symbol, kind)),
            }
        })
}

/// A definition's range identifies the target even when Ty has mangled its
/// name for a class body. A whole statement can contain several such targets.
#[salsa::tracked(returns(ref))]
fn function_local_targets(db: &dyn Db, file: File) -> Box<[(TextSize, TextSize)]> {
    let file = db.program_file(file);
    let parsed = ruff_db::parsed::parsed_module(db, file.python_file(db)).load(db);
    let index = ty_python_core::semantic_index(db, file);
    let mut targets = Vec::new();
    for scope in index.scope_ids() {
        let scope = scope.file_scope_id(db);
        // A walrus inside a comprehension writes to the enclosing scope.
        let Some((owner, body)) = index
            .ancestor_scopes(scope)
            .find(|(_, s)| s.kind() != ScopeKind::Comprehension)
        else {
            continue;
        };
        if !matches!(body.kind(), ScopeKind::Function | ScopeKind::Lambda) {
            continue;
        }
        let symbols = index.place_table(scope);
        let locals = index.place_table(owner);
        for (id, kind) in source_bindings(db, index, scope) {
            let name = symbols.symbol(id).name();
            if (scope == owner || matches!(kind, DefinitionKind::NamedExpression(_)))
                && locals.symbol_by_name(name).is_some_and(|s| s.is_local())
            {
                let range = kind.target_range(&parsed);
                targets.push((range.start(), range.end()));
            }
        }
    }
    targets.sort_unstable();
    targets.into_boxed_slice()
}

/// Find writes that can only use a local variable, such as a loop target.
/// Keep a site for the diagnostic if a function needs that name as a global.
#[salsa::tracked(returns(ref))]
fn local_only_stores(db: &dyn Db, file: File, start: usize) -> HashMap<Name, TextRange> {
    let file = db.program_file(file);
    let parsed = ruff_db::parsed::parsed_module(db, file.python_file(db)).load(db);
    let tail = &parsed.suite().slice(start..);
    let mut locals = HashMap::new();
    let Some(first) = tail.first() else {
        return locals;
    };
    let mut shared = HashSet::new();
    for write in crate::modules::value_writes(*tail) {
        // Deletions don't define a value, so ty doesn't list them below.
        if let ruff_python_ast::StmtKind::Delete(delete) = write.classify() {
            for target in delete.targets() {
                ruff_python_ast::helpers::any_over_expr(target, |e| {
                    if let ruff_python_ast::ExprKind::Name(n) = e.classify()
                        && n.ctx().is_del()
                    {
                        locals.entry(n.id().into()).or_insert(n.range());
                    }
                    false
                });
            }
        } else if let Some(target) = crate::modules::write_target(write) {
            shared.insert(target.range());
        }
    }
    let index = ty_python_core::semantic_index(db, file);
    let start = first.start();
    for scope in index.scope_ids() {
        let scope = scope.file_scope_id(db);
        if separate_frame(index, scope) {
            continue;
        }
        let table = index.place_table(scope);
        for (id, kind) in source_bindings(db, index, scope) {
            if !index.symbol_resolves_to_global_scope(id, scope) {
                continue;
            }
            let target = kind.target_range(&parsed);
            if target.start() >= start && !shared.contains(&target) {
                locals
                    .entry(table.symbol(id).name().clone())
                    .or_insert(target);
            }
        }
    }
    locals
}

impl Session {
    pub(crate) fn local_only_store(
        &self,
        module: usize,
        name: &str,
        start: usize,
    ) -> Option<TextRange> {
        local_only_stores(&self.db, self.files[module], start)
            .get(name)
            .copied()
    }

    /// A member slot is immutable. Verify the leaf target itself against
    /// the full semantic store list, including imports and nested globals.
    pub(crate) fn fixed_module_member(&self, module: usize, target: Expr<'_>) -> bool {
        self.fixed_module_binding(module, target) && self.unannotated_module_store(module, target)
    }

    /// Declarations without a value do not replace a runtime binding.
    pub(crate) fn fixed_module_binding(&self, module: usize, target: Expr<'_>) -> bool {
        let Some(name) = target.as_name_expr() else {
            return false;
        };
        let name = name.id();
        if is_builtin_name(name) || self.needs_mutable_slot(module, name) {
            return false;
        }
        let file = self.files[module];
        let index = ty_python_core::semantic_index(&self.db, self.db.program_file(file));
        let scope = FileScopeId::global();
        let Some(symbol) = index.place_table(scope).symbol_id(name) else {
            return false;
        };
        let parsed = self.parsed(file);
        unique(
            source_bindings(&self.db, index, scope)
                .filter_map(|(s, kind)| (s == symbol).then_some(kind))
                .filter(|kind| !matches!(kind, DefinitionKind::AnnotatedAssignment(a) if !a.has_value())),
        )
        .is_some_and(|kind| kind.target_range(&parsed) == target.range())
    }

    /// Determine if an entry assignment needs storage visible to later calls.
    pub(crate) fn needs_module_slot(&self, module: usize, name: &str) -> bool {
        module_uses(&self.db, self.files[module])
            .get(name)
            .is_some_and(|u| u.needs_slot)
    }

    pub(crate) fn needs_mutable_slot(&self, module: usize, name: &str) -> bool {
        module_uses(&self.db, self.files[module])
            .get(name)
            .is_some_and(|u| u.needs_slot && u.nested_write)
    }

    pub(crate) fn function_local_target(&self, module: usize, at: TextRange) -> bool {
        function_local_targets(&self.db, self.files[module])
            .binary_search(&(at.start(), at.end()))
            .is_ok()
    }

    pub(crate) fn may_update_global(&self, module: usize, name: &str, at: TextRange) -> bool {
        self.needs_mutable_slot(module, name) && !self.function_local_target(module, at)
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::Session;

    #[test]
    fn slot_requirements_refresh_after_edits() {
        let root = Path::new("/project");
        let mut session = Session::new(root, &[]).unwrap();
        let body = "def copy():\n    global right\n    right = left\n";
        let path = root.join("main.py");
        session
            .add(&path, &format!("{body}left = 1\n"), crate::SourceKind::File)
            .unwrap();
        assert!(session.needs_module_slot(0, "left"));
        assert!(session.needs_module_slot(0, "right"));
        session.write_file(path.to_str().unwrap(), body).unwrap();
        assert!(!session.needs_module_slot(0, "left"));
        assert!(session.needs_module_slot(0, "right"));
    }
}
