//! Enforces the closed typed subset independently of gradual Python typing.

use crate::syntax::{self, Declaration, FunctionEdit};
use ruff_db::diagnostic::Annotation;
use ruff_python_ast::UnaryOp;
use ruff_python_ast::visitor::Visitor;
use ruff_python_ast::{AstNode, CmpOp};
use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::result::Result as StdResult;
use std::sync::Arc;

pub(crate) use imre_ast::exceptions::builtin_id as exception_kind;
use imre_ast::providers::BUILTIN_FUNCTIONS;
use imre_ast::source_encoding::is_utf8_codec;
use ruff_python_ast as ast;
use ruff_text_size::{Ranged, TextRange, TextSize};

use crate::classes::Classes;
use crate::ir::{self, Binary, Builtin, Compare, Expr, ExprKind, RegexCapture, Statement, Type};
use crate::modules::{Binding, DefinitionId, Intrinsic, MethodId, ModuleId, SourceGraph};
use crate::narrowing;
use crate::types::Types;

pub(crate) mod phase;
// Checkers and their expression modules propagate signature dependencies with errors.
// Terminal-only validation and the graph driver use the standard Result.
use phase::{Failure, Kind, Report, Result, TypeDeclaration};

mod annotations;
pub(crate) use annotations::parameter_annotations;
mod argparse;
mod ascii;
mod assertion_syntax;
mod assignments;
mod asyncio;
mod binary_struct;
mod binascii;
mod builtin_attributes;
mod bytes;
mod cache_paths;
mod cached_properties;
mod calendar;
mod call_binding_errors;
mod callables;
mod caller_cache;
mod calls;
mod chainmap;
mod class_data;
mod class_super;
mod closed_calls;
mod cmp_keys;
mod codecs;
mod complex;
mod comprehensions;
mod conditional_functions;
mod consuming_lists;
mod contexts;
mod contextvars;
mod copying;
mod count_elements;
mod counter;
mod csv;
mod dataclass_values;
mod default_callbacks;
mod default_inputs;
mod defaultdict;
mod defaultdict_factory;
mod deque;
mod dictionary_iteration;
mod dispatch;
mod doctest;
mod documents;
mod enums;
mod errno;
mod exception_forwarders;
mod expandtabs;
mod expansions;
mod fixed_tuples;
mod fnmatch;
mod format_cursors;
mod fractions;
mod fromkeys;
mod fspath;
mod fstrings;
pub(crate) mod function_caches;
mod function_generics;
pub(crate) mod function_scope;
mod function_text;
mod functools;
mod numeric;
mod numeric_protocols;
mod record_aliases;
pub(crate) use functools::attrgetter_lookup;
mod hash_file;
mod hashlib;
mod heapq;
mod http_server;
mod import_errors;
mod inference;
mod inspect;
mod installation;
mod iterables;
mod itertools;
mod joined_lines;
mod json;
mod keyword_forwarding;
mod linecache;
mod list_fill;
mod literals;
pub(crate) use literals::integer_text;
mod local_classes;
mod local_functions;
mod logging;
mod logging_formatters;
mod logging_locks;
mod logging_records;
mod mapping_abc;
mod mapping_choice;
mod matching;
mod math;
mod math_reductions;
pub(crate) mod statistics;
mod tensor;
mod threads;

mod ast_guards;
mod ast_visitors;
mod module_specs;
mod module_values;
mod named_generators;
mod namedtuples;
mod namespace_items;
mod namespaces;
mod native_generators;
mod nonlocal_cells;
mod ord;
mod os;
mod packed_callbacks;
mod partials;
mod patchset;
mod paths;
mod pipelines;
mod platform;
mod posixpath;
mod power_bounds;
mod powers;
mod prefix_wrappers;
mod processes;
mod projected_equality;
mod properties;
mod python_ast;
mod random;
mod read_only_mappings;
mod reader_names;
mod readiness;
mod record_inputs;
mod records;
mod recursive_fields;
mod recursive_records;
mod regex;
mod row_joins;
mod sequences;
mod shutil;
mod sign_parameters;
pub(crate) use sign_parameters::only_compares_zero;
mod single_dispatch;
mod socket;
mod source_modules;
mod sqlite;
mod statements;
mod stdlib;
pub(crate) use stdlib::literal_replace_mismatch;
mod stream_guards;
mod string_io;
mod string_lists;
mod sys;
mod text;
mod text_wrapper;
mod time;
mod timed_handlers;
mod tomllib;
mod truthiness;
mod tuple_index;
mod tuple_operations;
mod typed_dictionaries;
mod typing;
mod unbound_locals;
mod unions;
mod unittest;
mod unittest_bound;
mod unittest_equality;
mod unittest_identity;
mod unittest_loader;
mod unittest_main;
mod unittest_mock;
mod unittest_patch;
mod unittest_setup;
mod unpacking;
mod urlsplit;
mod warnings;
mod weakref;
mod zip_sums;
mod zipfile;
use assignments::{LocalState, ValueSource};
pub(crate) use caller_cache::CallerCache;
use calls::{Parameter, ParameterKind, parameter};
pub(crate) use calls::{fixed_display_call_arguments, known_declared_argument, scalar_literal};
use comprehensions::Helpers;
pub(crate) use function_text::{docstring, docstring_literal};
use module_values::{Initialization, ModuleValues};

#[derive(Clone, Copy)]
enum ParameterOrigin {
    Unspecified,
    /// A source parameter without a written annotation, stub or implicit receiver type.
    Inferred,
    /// A list captured from an earlier, never rebound module assignment.
    ModuleList(DefinitionId),
    /// The body writes an item of another type through this inferred list.
    ListWrite {
        prior: Type,
        item: Type,
    },
    Stub,
    Source {
        declaration: TypeDeclaration,
        checks_calls: bool,
        /// Read from the original binding only if no code can rebind it.
        module_default: Option<DefinitionId>,
    },
}

#[derive(Clone)]
struct Signature {
    id: usize,
    plain_source_signature: bool,
    /// Recheck entry values after any caller-side transformations.
    keyword_entry: Option<Arc<crate::modules::KeywordEntry>>,
    /// A direct variadic call may reuse the input tuple only for element reads.
    can_borrow_pack: bool,
    asynchronous: bool,
    parameter_declarations: Arc<[ParameterOrigin]>,
    params: Vec<Parameter>,
    returns: Type,
    method: Option<records::MethodContext>,
}

impl Signature {
    fn module_lists(&self) -> impl Iterator<Item = (usize, DefinitionId)> + '_ {
        self.parameter_declarations
            .iter()
            .enumerate()
            .filter_map(|(i, origin)| match origin {
                ParameterOrigin::ModuleList(id) => Some((i, *id)),
                _ => None,
            })
    }

    fn module_defaults(&self) -> impl Iterator<Item = (usize, DefinitionId, bool)> + '_ {
        self.parameter_declarations
            .iter()
            .enumerate()
            .filter_map(|(i, origin)| match origin {
                ParameterOrigin::ModuleList(id) => Some((i, *id, true)),
                ParameterOrigin::Source {
                    module_default: Some(id),
                    ..
                } => Some((i, *id, false)),
                _ => None,
            })
    }

    fn parameter_declaration(&self, index: usize) -> Option<TypeDeclaration> {
        match self.parameter_declarations.get(index)? {
            ParameterOrigin::Source {
                declaration,
                checks_calls: true,
                ..
            } => Some(*declaration),
            _ => None,
        }
    }

    fn inferred_formal(&self, index: usize) -> bool {
        matches!(
            self.parameter_declarations.get(index),
            Some(ParameterOrigin::Inferred | ParameterOrigin::ListWrite { .. })
        )
    }
}

type InitializerDefaults = HashMap<usize, Vec<(usize, Expr)>>;

/// Checked uses select the minimum instance layout across all callers.
/// A reflective read or deletion alone cannot introduce a new attribute.
#[derive(Clone, Copy)]
struct AttributeUse {
    payload: Type,
    extra_write: bool,
}

struct ClassInfo<'a> {
    graph: &'a SourceGraph,
    types: &'a Types,
    parsers: argparse::Parsers,
    declarations: &'a Classes<'a>,
    fields: Vec<Vec<Type>>,
    /// Optional mutable fields whose checked stores require an ancestor layout.
    widened_record_fields: HashSet<(usize, usize)>,
    /// Record fields on a statically traced strong ownership cycle.
    traced: HashSet<(usize, usize)>,
    /// Exact class to its constructor-only (field slot, target span).
    parent_links: HashMap<usize, (usize, TextRange)>,
    child_sequences: HashMap<usize, recursive_fields::Children>,
    child_sequence_reads: HashSet<(ModuleId, TextRange)>,
    methods: Vec<HashMap<String, Signature>>,
    super_methods: HashMap<records::MethodContext, Signature>,
    setters: Vec<HashMap<String, Signature>>,
    /// Declared record types whose truth must be selected by concrete layout.
    truth_dispatch: HashSet<usize>,
    /// Equality-only records need a real Python comparison and are not hashable.
    equality_dispatch: HashSet<usize>,
    inequality_dispatch: HashSet<usize>,
    keyword_copies: HashSet<usize>,
    /// Original base called by a constructor with statically forwarded packs.
    forwarded_initializers: HashMap<usize, DefinitionId>,
    /// Range of typed keywords synthesized at one resolved base initializer.
    split_options: HashMap<usize, std::ops::Range<usize>>,
    /// Single-use local function definitions with one proved receiving ABI.
    forwarded_callbacks: HashMap<(ModuleId, TextRange), Type>,
    /// Fresh, nonescaping keyword packs split across one closure boundary.
    forwarded_packs: HashMap<(ModuleId, TextRange), keyword_forwarding::callbacks::Pack>,
    nonreturning_functions: HashSet<usize>,
    /// One proof per layout when an optional native dependency is absent.
    unavailable_layouts: std::cell::OnceCell<Vec<bool>>,
    cached: HashMap<usize, function_caches::Policy>,
    cached_properties: cached_properties::Slots,
    setup_fields: unittest_setup::Slots,
    attribute_uses: Vec<std::cell::Cell<Option<AttributeUse>>>,
    default_uses: std::cell::OnceCell<HashSet<(ModuleId, TextRange)>>,
    generators: HashSet<usize>,
    // Original signature and a separately checked specialization for this call site.
    delegated_rows: HashMap<(ModuleId, TextRange), (usize, Signature)>,
    /// Direct lookups that can return a delegated binary buffer.
    buffer_calls: HashMap<usize, Signature>,
    producer_items: HashMap<usize, native_generators::Item>,
    contexts: HashMap<usize, Type>,
}

impl<'a> ClassInfo<'a> {
    /// Reserves nominal field offsets and resolves declared types before checking methods.
    fn new(
        graph: &'a SourceGraph,
        types: &'a Types,
        declarations: &'a mut Classes<'a>,
    ) -> StdResult<(Self, InitializerDefaults), Report> {
        let mut initializer_defaults = InitializerDefaults::new();
        types.set_exception_declarations(declarations.exception_declarations.clone());
        types.set_value_structs(
            declarations
                .definitions
                .iter()
                .enumerate()
                .filter_map(|(id, class)| {
                    class
                        .dataclass
                        .is_some_and(|d| d.value_struct)
                        .then_some(id)
                })
                .collect(),
        );
        types.set_pathlike_records(
            declarations
                .definitions
                .iter()
                .enumerate()
                .filter_map(|(id, class)| {
                    class
                        .methods
                        .iter()
                        .any(|method| method.name.as_str() == "__fspath__")
                        .then_some(id)
                })
                .collect(),
        );
        let mut exact_record_arms = HashSet::new();
        let mut identity_keys = HashSet::new();
        let mut custom_truth = HashSet::new();
        let mut truth_dispatch = HashSet::new();
        let mut equality_dispatch = HashSet::new();
        let mut inequality_dispatch = HashSet::new();
        for (id, class) in declarations.definitions.iter().enumerate() {
            // Ordinary object identity is stable even for mutable records.
            // Exclude inherited protocols, decorators, custom slots, and
            // explicit __hash__ = None. A subclass can change either slot.
            if class.can_instantiate()
                && !graph.modules[class.definition.module].bundled
                && class.node().decorator_list().is_empty()
                && class
                    .node()
                    .arguments()
                    .as_ref()
                    .is_none_or(|a| a.is_empty())
                && class.bases.is_empty()
                && class.dataclass.is_none()
                && class.enum_members.is_none()
                && class.custom_eq.is_none()
                && !class.mapping
                && !class.toml_hash
                && !class.is_uuid(graph)
                && ["__eq__", "__hash__"].iter().all(|&name| {
                    !class.concrete_methods.contains(name)
                        && !class.static_bindings.contains_key(name)
                })
            {
                identity_keys.insert(id);
            }
            if class.dataclass.is_none()
                && !graph.modules[class.definition.module].bundled
                && class.concrete_methods.contains("__eq__")
            {
                equality_dispatch.insert(id);
                equality_dispatch.extend(class.bases.iter().copied());
            }
            if class.concrete_methods.contains("__ne__")
                && graph.modules[class.definition.module].is_python_source()
            {
                inequality_dispatch.insert(id);
                inequality_dispatch.extend(class.bases.iter().copied());
            }
            let length = class.mapping || class.concrete_methods.contains("__len__");
            if length || class.concrete_methods.contains("__bool__") {
                custom_truth.insert(id);
                if length {
                    truth_dispatch.insert(id);
                }
                if class.can_instantiate() {
                    // A concrete subclass can inhabit a variable annotated with any base.
                    truth_dispatch.extend(class.bases.iter().copied());
                }
            } else if class.dataclass.is_none()
                && class.can_instantiate()
                && (class.fixed_slots
                    || (graph.modules[class.definition.module].is_python_source()
                        && matches!(declarations.instance(id), Type::Class(_))
                        && class.node().decorator_list().is_empty()
                        && class.bases.is_empty()
                        && class.attribute_delegate.is_none()
                        && !class.concrete_methods.contains("__getattr__")
                        && !class.concrete_methods.contains("__getattribute__")))
            {
                // A trailing attribute dictionary changes field visibility,
                // never the identity of an ordinary record descriptor.
                exact_record_arms.insert(id);
            }
        }
        // Before resolving recursive field annotations, establish which
        // classes have exactly one possible descriptor. A base
        // could otherwise overlap a sibling arm through a concrete subclass.
        for class in &declarations.definitions {
            if class.can_instantiate() {
                for base in &class.bases {
                    exact_record_arms.remove(base);
                }
            }
        }
        for class in &declarations.definitions {
            for base in &class.bases {
                identity_keys.remove(base);
            }
        }
        types.set_identity_keys(identity_keys);
        types.set_exact_record_arms(exact_record_arms);
        types.set_custom_truth(custom_truth);
        record_aliases::collect(graph, declarations, types);
        // Permit forward references while reading field annotations. Refine
        // these candidates once every record's concrete field types are known.
        let mut hashable = declarations
            .definitions
            .iter()
            .enumerate()
            .filter_map(|(id, class)| {
                (class.is_uuid(graph)
                    || class
                        .dataclass
                        .is_some_and(|options| options.frozen && options.eq))
                .then_some(id)
            })
            .collect::<HashSet<_>>();
        types.set_hashable_records(hashable.clone());
        let mut fields = declarations
            .definitions
            .iter()
            .enumerate()
            .map(|(class_id, class)| {
                class
                    .fields
                    .iter()
                    .enumerate()
                    .map(|(field_index, field)| {
                        if field.name == crate::classes::TEXT_WRAPPER_SLOT {
                            return Ok(Type::TextWrapper);
                        }
                        if field.name == crate::classes::EXCEPTION_ARGS_SLOT
                            || class.forwarder.is_some()
                        {
                            return Ok(Type::ObjectValue);
                        }
                        let module = &graph.modules[field.module];
                        let crate::classes::FieldType::Annotation(annotation) = &field.ty else {
                            return Ok(Type::Unrepresented);
                        };
                        let invalid =
                            |message: &str| Report::at(&module.source, &field.ty, message);
                        annotation_in_class(
                            annotation.node(),
                            graph,
                            field.module,
                            declarations,
                            types,
                            Some(class_id),
                        )
                        .and_then(|ty| {
                            if class.dataclass.is_some_and(|d| d.value_struct)
                                && !matches!(ty, Type::Float | Type::Bool)
                            {
                                return Err(invalid("imre.struct fields must be float or bool"));
                            }
                            if field.weak_proxy {
                                let Type::Class(id) = ty else {
                                    return Err(invalid(
                                        "a weak proxy field requires a record annotation",
                                    ));
                                };
                                return Ok(Type::WeakProxy(id));
                            }
                            if let Some(default) = records::field_default(
                                field,
                                ty,
                                types,
                                &graph.modules[field.module].source,
                            )? && class.generated_initializer
                                && matches!(
                                    field.default,
                                    Some(crate::classes::FieldDefault::Factory(_))
                                )
                            {
                                initializer_defaults
                                    .entry(class_id)
                                    .or_default()
                                    .push((field_index, default));
                            }
                            if callables::contains_callable(ty, types)
                                && callables::field_signature(ty, types).is_none()
                            {
                                Err(invalid(
                                    "a callable field requires an exact synchronous signature",
                                ))
                            } else if class.toml_hash && ty == Type::JsonObject {
                                // The constructor accepts its declared default. The hash reads
                                // these fields together using the stored TOML representation.
                                Ok(documents::MAP)
                            } else {
                                Ok(ty)
                            }
                        })
                        .map_err(|error| error.with_path(&module.path))
                    })
                    .collect::<StdResult<Vec<_>, _>>()
            })
            .collect::<StdResult<Vec<_>, _>>()?;
        for (id, class) in declarations.definitions.iter().enumerate() {
            if class.can_instantiate() && !class.bases.is_empty() {
                types.add_concrete_subclass(id, &class.bases);
            }
            if class
                .bases
                .iter()
                .any(|&base| !fields[id].starts_with(&fields[base]))
            {
                return Err(graph.modules[class.definition.module].diagnostic(
                    &class.node(),
                    "inherited fields must keep their exact types and offsets",
                ));
            }
        }
        let cached_properties = cached_properties::slots(graph, types, declarations, &mut fields)?;
        let setup_fields = unittest_setup::slots(graph, types, declarations, &mut fields)?;
        loop {
            let before = hashable.len();
            hashable.retain(|&id| {
                // A UUID-typed key may hold a subclass with different equality or hashing.
                if declarations.definitions[id].is_uuid(graph)
                    && !types.concrete_subclasses(id).is_empty()
                {
                    return false;
                }
                declarations.definitions[id].toml_hash
                    || declarations.definitions[id]
                        .dataclass
                        .is_some_and(|d| d.value_struct)
                    || declarations.definitions[id]
                        .fields
                        .iter()
                        .zip(&fields[id])
                        .all(|(field, &ty)| !field.compare || types.immutable_key_field(ty))
            });
            if hashable.len() == before {
                break;
            }
            types.set_hashable_records(hashable.clone());
        }
        for (id, class) in declarations.definitions.iter().enumerate() {
            if class.toml_hash {
                if !fields[id]
                    .iter()
                    .all(|&ty| matches!(ty, Type::JsonObject | documents::MAP))
                {
                    return Err(graph.modules[class.definition.module].diagnostic(
                        &class.node(),
                        "a TOML hash projection requires exact document object fields",
                    ));
                }
                types.mark_fallible_key(id);
            }
        }
        loop {
            let mut changed = false;
            for &id in &hashable {
                if declarations.definitions[id]
                    .fields
                    .iter()
                    .zip(&fields[id])
                    .any(|(field, &ty)| field.compare && types.fallible_key(ty))
                {
                    changed |= types.mark_fallible_key(id);
                }
            }
            if !changed {
                break;
            }
        }
        let parsers = argparse::Parsers::collect(graph, types, declarations, &mut fields);
        let parent_links = declarations
            .definitions
            .iter()
            .enumerate()
            .filter_map(|(id, record)| {
                Self::parent_link(id, record, &fields[id], types).map(|link| (id, link))
            })
            .collect();
        let child_sequences: HashMap<_, _> = (0..fields.len())
            .filter_map(|id| {
                recursive_fields::Children::candidate(id, declarations, &fields, types)
                    .map(|entry| (id, entry))
            })
            .collect();
        let child_sequence_reads = if child_sequences.is_empty() {
            HashSet::new()
        } else {
            recursive_fields::reads(graph)
        };
        let mut classes = Self {
            graph,
            types,
            parsers,
            traced: HashSet::new(),
            widened_record_fields: HashSet::new(),
            parent_links,
            child_sequences,
            child_sequence_reads,
            truth_dispatch,
            equality_dispatch,
            inequality_dispatch,
            methods: vec![HashMap::new(); fields.len()],
            super_methods: HashMap::new(),
            setters: vec![HashMap::new(); fields.len()],
            keyword_copies: HashSet::new(),
            forwarded_initializers: HashMap::new(),
            split_options: HashMap::new(),
            forwarded_callbacks: HashMap::new(),
            forwarded_packs: HashMap::new(),
            nonreturning_functions: HashSet::new(),
            unavailable_layouts: std::cell::OnceCell::new(),
            cached: HashMap::new(),
            cached_properties,
            setup_fields,
            attribute_uses: vec![std::cell::Cell::new(None); declarations.definitions.len()],
            default_uses: std::cell::OnceCell::new(),
            generators: HashSet::new(),
            delegated_rows: HashMap::new(),
            buffer_calls: HashMap::new(),
            producer_items: HashMap::new(),
            contexts: HashMap::new(),
            declarations,
            fields,
        };
        classes.validate_fields(graph)?;
        Ok((classes, initializer_defaults))
    }

    /// A direct optional link to an older instance cannot close a cycle.
    /// In a handwritten initializer require the first executable store
    /// to copy a constructor parameter into the new receiver. Generated
    /// dataclass stores can only copy arguments. Reject later writes at the
    /// same point as every other explicit field store. Ordinary special
    /// methods cannot be called explicitly or acquired as function values.
    fn parent_link(
        class: usize,
        record: &crate::classes::Class<'_>,
        layout: &[Type],
        types: &Types,
    ) -> Option<(usize, TextRange)> {
        if !record.bases.is_empty()
            || !types.concrete_subclasses(class).is_empty()
            || record.forwarder.is_some()
            || !record.can_instantiate()
        {
            return None;
        }
        if let Some(options) = record.dataclass {
            // The generated initializer copies fields in declaration order,
            // giving each store its annotation range. No store publishes
            // the receiver. Restrict the link to an input (or None) and
            // keep checking every other field in the ownership graph.
            if !record.generated_initializer
                || options.value_struct
                || record
                    .methods
                    .iter()
                    .any(|m| m.name.as_str() == "__post_init__")
            {
                return None;
            }
            let field = layout
                .iter()
                .position(|&ty| types.payload(ty) == Some(Type::Class(class)))?;
            let declared = record.fields.get(field)?;
            if declared.weak_proxy || declared.default.as_ref().is_some_and(|value|
            !matches!(value, crate::classes::FieldDefault::Scalar(node) if node.node().is_none_literal_expr()))
        {
            return None;
            }
            return Some((field, declared.ty.range()));
        }
        let index = record.initializer?;
        if record.method_origins[index] != record.definition {
            return None;
        }
        let init = &record.methods[index];
        let first = init.node().body().iter().find(|stmt| {
            !matches!(stmt.classify(),
            ast::StmtKind::Expr(s) if s.value().is_string_literal_expr())
        })?;
        let (target, value) = crate::classes::initializer_slot(init.node(), first)?;
        let mut params = init.node().parameters().iter_non_variadic();
        let name = crate::classes::receiver_field(target, params.next()?.name().as_str())?;
        let arg = value.as_name_expr()?;
        if !params.any(|p| p.name().as_str() == arg.id()) {
            return None;
        }
        let field = record.fields.iter().position(|f| f.name == name)?;
        let declared = &record.fields[field];
        if declared.weak_proxy
            || declared.default.is_some()
            || !matches!(declared.ty, crate::classes::FieldType::Annotation(_))
            || types.payload(*layout.get(field)?) != Some(Type::Class(class))
        {
            return None;
        }
        Some((field, target.range()))
    }

    fn validate_fields(&mut self, graph: &SourceGraph) -> StdResult<(), Report> {
        // Rebuild tracing evidence after field inference. This concerns
        // storage types, not method signatures.
        self.traced.clear();
        // Each omitted recursive edge strictly decreases in construction
        // order. Keep indirect paths through mutable containers.
        let mut ownership = std::borrow::Cow::Borrowed(&self.fields);
        // A callback owns its receiver through the callable or partial
        // record. Its function signature alone does not describe these
        // edges. The collector walks their descriptors at a safe point.
        for (id, class) in self.declarations.definitions.iter().enumerate() {
            if class.callback_fields.is_empty() {
                continue;
            }
            for (slot, field) in class.fields.iter().enumerate() {
                if class.callback_fields.contains(&field.name)
                    && matches!(self.fields[id][slot], Type::Callable(_))
                {
                    self.traced.insert((id, slot));
                    ownership.to_mut()[id][slot] = Type::None;
                }
            }
        }
        for (&owner, &(field, _)) in &self.parent_links {
            ownership.to_mut()[owner][field] = Type::None;
        }
        // Several optional links can be initialized together. Only remove
        // the links when the constructor and every possible store are known.
        for (owner, fields) in self.fields.iter().enumerate() {
            let link = |ty| self.types.payload(ty) == Some(Type::Class(owner));
            if fields.iter().any(|&ty| link(ty)) && self.only_earlier_children(graph, owner) {
                for ty in &mut ownership.to_mut()[owner] {
                    if link(*ty) {
                        *ty = Type::None;
                    }
                }
            }
        }
        for (&owner, children) in &self.child_sequences {
            if children.acyclic(owner, &self.fields, self.types) {
                ownership.to_mut()[owner][children.slot] = Type::None;
            }
        }
        while let Some((root, cycle)) = Self::field_cycle(&ownership, self.types) {
            // Only erase a component from the proof once every possible
            // internal owner, including subclass layouts, is traceable.
            if let Some(slots) = recursive_fields::trace_component(self, &cycle) {
                for (id, slot) in slots {
                    ownership.to_mut()[id][slot] = Type::None;
                    self.traced.insert((id, slot));
                }
                continue;
            }
            // Report the actual retaining fields. The first class that can
            // reach a cycle need not be a participant in it.
            let mut location = None;
            let mut chain = Vec::new();
            for (offset, &ty) in cycle.iter().enumerate() {
                if let Type::Class(id) = ty {
                    let class = &self.declarations.definitions[id];
                    let next = cycle[(offset + 1) % cycle.len()];
                    if let Some(index) = ownership[id].iter().position(|&ty| ty == next)
                        && let Some(field) = class.fields.get(index)
                    {
                        location.get_or_insert(field);
                        chain.push(format!("{}.{}", class.name, field.name));
                    } else {
                        chain.push(class.name.to_string());
                    }
                }
            }
            let reason = "cyclic heap types are unsupported";
            if let Some(field) = location {
                chain.push(chain[0].clone());
                return Err(graph.modules[field.module].diagnostic(
                    &field.ty,
                    &format!("{reason} (ownership path {})", chain.join(" -> ")),
                ));
            }
            let class = &self.declarations.definitions[root];
            return Err(graph.modules[class.definition.module].diagnostic(&class.node(), reason));
        }
        let mut seen = HashSet::new();
        let mut pending = Vec::new();
        for (class, field_types) in self.declarations.definitions.iter().zip(&self.fields) {
            for (field, &ty) in class.fields.iter().zip(field_types) {
                pending.push(ty);
                while let Some(ty) = pending.pop() {
                    if !seen.insert(ty) {
                        continue;
                    }
                    let key = self
                        .types
                        .mapping(ty)
                        .map(|(key, _)| key)
                        .or_else(|| self.types.set_element(ty));
                    if key.is_some_and(|key| !self.types.table_key(key)) {
                        return Err(graph.modules[field.module].diagnostic(&field.ty, "record keys require a frozen dataclass with immutable comparison fields"));
                    }
                    pending.extend(self.types.children(ty));
                }
            }
        }
        Ok(())
    }

    #[cfg(test)]
    fn cyclic_field_root(fields: &[Vec<Type>], types: &Types) -> Option<usize> {
        Self::field_cycle(fields, types).map(|(root, _)| root)
    }

    fn field_cycle(fields: &[Vec<Type>], types: &Types) -> Option<(usize, Vec<Type>)> {
        // Interned shapes can share whole subgraphs (e.g. repeated tuple
        // elements). Visit each container as well as each class just once.
        enum State {
            Active(usize),
            Done,
        }
        enum Step {
            Visit(Type),
            Finish(Type),
        }
        let mut states = HashMap::new();
        let mut pending = Vec::new();
        let mut path = Vec::new();
        for root in 0..fields.len() {
            pending.push(Step::Visit(Type::Class(root)));
            while let Some(step) = pending.pop() {
                match step {
                    Step::Finish(ty) => {
                        path.pop();
                        states.insert(ty, State::Done);
                    }
                    Step::Visit(ty) => {
                        match states.get(&ty) {
                            Some(State::Active(offset)) => {
                                return Some((root, path[*offset..].to_vec()));
                            }
                            Some(State::Done) => continue,
                            None => {}
                        }
                        states.insert(ty, State::Active(path.len()));
                        path.push(ty);
                        pending.push(Step::Finish(ty));
                        if let Type::Class(id) = ty {
                            pending.extend(fields[id].iter().copied().map(Step::Visit));
                            pending.extend(
                                types
                                    .concrete_subclasses(id)
                                    .iter()
                                    .copied()
                                    .map(Step::Visit),
                            );
                        } else {
                            pending.extend(types.children(ty).into_iter().map(Step::Visit));
                        }
                    }
                }
            }
        }
        None
    }
}

const RESERVED: &[&str] = &[
    "int",
    "float",
    "bool",
    "str",
    "repr",
    "property",
    "classmethod",
    "staticmethod",
    "bytes",
    "list",
    "tuple",
    "dict",
    "set",
    "len",
    "abs",
    "pow",
    "chr",
    "sorted",
    "divmod",
    "isinstance",
    "issubclass",
    "input",
    "print",
    "range",
    "enumerate",
    "map",
    "filter",
    "sum",
    "min",
    "max",
    "zip",
    "reversed",
    "any",
    "all",
    "open",
    "None",
    "True",
    "False",
    "__debug__",
    "__name__",
    "__file__",
];

pub(crate) fn reserved_builtin_function(name: &str) -> bool {
    RESERVED.contains(&name) && imre_ast::providers::BUILTIN_FUNCTIONS.contains(&name)
}

fn reserved(name: &str) -> bool {
    RESERVED.contains(&name) || exception_kind(name).is_some()
}

/// A source exception can have the same spelling as a builtin. Use the
/// resolved declaration, never the spelling, for both raises and handlers.
/// Static bindings cannot model an earlier access that still sees the builtin.
fn declared_exception_shadow(
    graph: &SourceGraph,
    classes: &Classes,
    module: ModuleId,
    name: &str,
    binding: Binding,
) -> bool {
    let Binding::Definition(def) = binding else {
        return false;
    };
    if exception_kind(name).is_none()
        || !(classes.exceptions.contains_key(&def)
            || (!graph.includes(def) && crate::modules::exception_base(graph, def)))
    {
        return false;
    }
    let body = &graph.modules[module].parsed.syntax().body();
    let site = if def.module == module
        && matches!(body.get(def.statement).map(|node|node.classify()), Some(ast::StmtKind::ClassDef(class)) if class.name().as_str() == name)
    {
        def.statement
    } else {
        let Some(index) = body.iter().position(|stmt| {
            matches!(stmt.classify(), ast::StmtKind::ImportFrom(import) if import.names().iter().any(|alias|
                alias.asname().as_ref().unwrap_or(&alias.name()).as_str() == name))
        }) else {
            return false;
        };
        index
    };
    let prefix = &body.slice(..=site);
    let mut pending = HashSet::from([name.to_owned()]);
    let reads = |suite: ast::Suite<'_>, names: &HashSet<String>| {
        ast::helpers::any_over_body(
            suite,
            |expr| matches!(expr.classify(), ast::ExprKind::Name(read) if names.contains(read.id())),
        )
    };
    if !reads(*prefix, &pending) {
        return true;
    }
    // Function bodies resolve globals when called. Mark every earlier
    // function that can reach this read, including indirect callers.
    // A decorator can run its argument while the binding is still absent.
    let mut first = None;
    loop {
        let mut changed = false;
        for (statement, stmt) in prefix.iter().enumerate() {
            if let ast::StmtKind::FunctionDef(f) = stmt.classify()
                && graph.includes(DefinitionId { module, statement })
                && !pending.contains(f.name().as_str())
                && reads(f.body(), &pending)
            {
                if !f.decorator_list().is_empty() {
                    return false;
                }
                first = Some(first.map_or(statement, |at: usize| at.min(statement)));
                changed |= pending.insert(f.name().to_string());
            }
        }
        if !changed {
            break;
        }
    }
    // A later import could observe an incompletely initialized module.
    // Defaults, decorators and bases still run at definition time, even
    // for a function whose body does not enter the reachable program.
    for (statement, stmt) in prefix.iter().enumerate() {
        if first.is_some_and(|at| at < statement)
            && matches!(
                stmt.classify(),
                ast::StmtKind::Import(_) | ast::StmtKind::ImportFrom(_)
            )
        {
            return false;
        }
        let early_read = if stmt.is_function_def_stmt() {
            struct Header<'s> {
                pending: &'s HashSet<String>,
                found: bool,
            }
            impl<'a> ast::visitor::Visitor<'a> for Header<'_> {
                fn visit_body(&mut self, _: ast::Suite<'a>) {}
                fn visit_expr(&mut self, expr: ast::Expr<'a>) {
                    if !self.found {
                        if expr
                            .as_name_expr()
                            .is_some_and(|n| self.pending.contains(n.id()))
                        {
                            self.found = true;
                        } else {
                            ast::visitor::walk_expr(self, expr.classify());
                        }
                    }
                }
            }
            let mut header = Header {
                pending: &pending,
                found: false,
            };
            ast::visitor::Visitor::visit_stmt(&mut header, stmt);
            header.found
        } else {
            reads(prefix.slice(statement..=statement), &pending)
        };
        if early_read {
            return false;
        }
    }
    true
}

fn debug_operand(name: ast::ExprName<'_>, python_optimization: i32) -> Option<ExprKind> {
    (name.id() == "__debug__").then(|| ExprKind::Bool(python_optimization == 0))
}

fn pattern_elements(target: ast::Expr<'_>) -> Option<ast::NodeList<'_, ast::kind::Expr>> {
    match target.classify() {
        ast::ExprKind::Tuple(tuple) => Some(tuple.elts()),
        ast::ExprKind::List(list) => Some(list.elts()),
        _ => None,
    }
}

/// Resolves the project-wide call graph without changing source-level namespaces.
#[cfg(test)]
pub(crate) fn lower(graph: &SourceGraph) -> StdResult<ir::Module, String> {
    Ok(lower_current(graph, None, None)
        .map_err(|report| report.to_string())?
        .expect("a fixed set of methods cannot request another lowering")
        .ir
        .0)
}

pub(crate) fn lower_with_caller_cache(
    graph: &mut SourceGraph,
    mut cache: Option<&mut CallerCache>,
) -> StdResult<crate::FixedProgram, Report> {
    let mut implicit_methods = HashSet::new();
    loop {
        let before = implicit_methods.len();
        let lowered = lower_current(graph, cache.take(), Some(&mut implicit_methods));
        if let Err(reason) = &lowered
            && let Kind::MissingMethod(method) = reason.kind
        {
            implicit_methods.insert(method);
        }
        if let Some(lowered) = lowered.transpose()
            && implicit_methods.len() == before
        {
            return lowered;
        }
        // Typed operations can discover implicit calls on concrete classes.
        // Include those implementations and their dependencies before retrying.
        graph.include_implicit_methods(&implicit_methods);
    }
}

fn lower_current(
    graph: &SourceGraph,
    cache: Option<&mut CallerCache>,
    implicit_methods: Option<&mut HashSet<MethodId>>,
) -> StdResult<Option<crate::FixedProgram>, Report> {
    let mut inference = inference::Inference::default();
    lower_graph(graph, cache, implicit_methods, &mut inference)
}

pub(crate) fn fixed_frame_entry(function: ast::StmtFunctionDef<'_>) -> bool {
    !function.is_async() && function.decorator_list().is_empty() && fixed_frame_parameters(function)
}

fn fixed_frame_parameters(function: ast::StmtFunctionDef<'_>) -> bool {
    function.type_params().is_none()
        && function.parameters().first_vararg().is_none()
        && function.parameters().last_kwarg().is_none()
}

/// A newly reachable key formatter changes the method table. Return no program until it is included.
fn lower_graph(
    graph: &SourceGraph,
    mut cache: Option<&mut CallerCache>,
    implicit_methods: Option<&mut HashSet<MethodId>>,
    inference: &mut inference::Inference,
) -> StdResult<Option<crate::FixedProgram>, Report> {
    let types = Types::default();
    typing::collect_sites(graph, &types);
    namedtuples::collect(graph, &types)?;
    let mut declarations = Classes::collect(graph)?;
    graph.check_name_collisions()?;
    namedtuples::typed_layouts(graph, &mut declarations, &types)?;
    let (mut classes, mut initializer_defaults) = ClassInfo::new(graph, &types, &mut declarations)?;
    let deferred_equality = dataclass_values::validate(&classes, graph, &types)?;
    let mut signatures = HashMap::new();
    let mut definitions = Vec::new();
    let mut callable_definitions = Vec::new();
    for (module_id, module) in graph.modules.iter().enumerate() {
        if !module.executable.is_empty() {
            inference.discover_displays(graph, module_id, None);
        }
        for (name, binding) in &module.bindings {
            if reserved(name)
                && !(matches!(binding, Binding::Value(_))
                    && BUILTIN_FUNCTIONS.contains(&name.as_str()))
                && graph.builtin_function_shadow(name, *binding).is_none()
                && !declared_exception_shadow(
                    graph,
                    classes.declarations,
                    module_id,
                    name,
                    *binding,
                )
                && !matches!(
                    (name.as_str(), binding),
                    (
                        "open",
                        Binding::Intrinsic(
                            Intrinsic::BuiltinsOpen
                                | Intrinsic::GzipOpen
                                | Intrinsic::Fd(ir::FdOperation::Open)
                        )
                    ) | ("print", Binding::Intrinsic(Intrinsic::BuiltinsPrint))
                        | (
                            "filter",
                            Binding::Intrinsic(Intrinsic::Fnmatch(
                                ir::FnmatchOperation::Filter { .. }
                            ))
                        )
                )
            {
                return Err(module.diagnostic(
                    &module.parsed.syntax(),
                    "a static binding uses a reserved builtin name",
                ));
            }
        }
        for (statement_id, statement) in module.parsed.syntax().body().iter().enumerate() {
            let owner = DefinitionId {
                module: module_id,
                statement: statement_id,
            };
            match statement.classify() {
                ast::StmtKind::Assign(assign)
                    if assign
                        .value()
                        .as_dict_expr()
                        .is_some_and(|d| d.items().is_empty())
                        && let Some([ast::ExprKind::Name(_)]) = assign
                            .targets()
                            .as_array()
                            .map(|nodes| nodes.map(|node| node.classify()))
                        && !module.bundled =>
                {
                    inference.discover_mapping_stores();
                }
                ast::StmtKind::Assign(assign)
                    if assign
                        .value()
                        .as_list_expr()
                        .is_some_and(|list| list.elts().is_empty())
                        && let Some([target]) = assign.targets().as_array()
                        && target.as_name_expr().is_some_and(|name| {
                            module.bindings.get(name.id()) == Some(&Binding::Value(owner))
                        })
                        && !module.rebound_values.contains(&statement_id)
                        && graph.session.unannotated_module_store(module_id, target) =>
                {
                    inference.discover_module_list(&types, owner);
                }
                ast::StmtKind::FunctionDef(function) => {
                    if !graph.includes(owner) {
                        continue;
                    }
                    let cached = function_caches::policy(graph, module_id, function)?;
                    let plain_signature = module.is_program_source() && fixed_frame_entry(function);
                    let mut function = Declaration::Parsed(function);
                    if cached.is_none() && !module.overloads.contains(&statement_id) {
                        default_callbacks::prepare(graph, owner, &mut function);
                    }
                    if module.overloads.contains(&statement_id) {
                        graph.runtime_overload(module_id, function.node().name().range());
                        typing::strip_overload(&mut function);
                    }
                    if cached.is_some()
                        || graph.decorated_functions.contains(&owner)
                        || inspect::marks_function(graph, module_id, function.node())
                        || (!function.node().decorator_list().is_empty()
                            && function
                                .node()
                                .decorator_list()
                                .iter()
                                .all(|d| graph.identity_decorator(module_id, d)))
                    {
                        let mut edit = FunctionEdit::new(function.node());
                        edit.decorators = Some(Default::default());
                        function = edit.finish();
                    }
                    let context = contexts::prepare(
                        &mut function,
                        graph,
                        module_id,
                        classes.declarations,
                        &types,
                        None,
                    )?;
                    let mut generator_contract = None;
                    let element = if context.is_some() {
                        None
                    } else {
                        native_generators::item_type(
                            function.node(),
                            function.node().decorator_list(),
                            graph,
                            module_id,
                            &classes,
                            &types,
                            &mut generator_contract,
                        )?
                    };
                    if element.is_some() {
                        if cached.is_some() {
                            return Err(module.diagnostic(
                                &function.node(),
                                "generator functions cannot be cached",
                            ));
                        }
                        let range = function
                            .node()
                            .returns()
                            .map_or(function.node().name().range(), |node| node.range());
                        function.void_frame(range, false);
                    }
                    let defaults =
                        if cached.is_some() || !function.node().decorator_list().is_empty() {
                            // A wrapper can distinguish omitted keywords from explicitly supplied defaults.
                            keyword_forwarding::Defaults::local(module_id)
                        } else {
                            keyword_forwarding::prepare(
                                graph,
                                module_id,
                                &mut function,
                                classes.declarations,
                            )
                        };
                    let specialized = if matches!(&function, Declaration::Parsed(_)) {
                        prefix_wrappers::specialize(
                            &mut function,
                            owner,
                            graph,
                            &classes,
                            inference,
                        )
                    } else {
                        None
                    };
                    let mut signature = match specialized.map_or_else(
                        || {
                            signature(
                                function.node(),
                                function.node().decorator_list(),
                                graph,
                                defaults,
                                &classes,
                                None,
                                inference,
                            )
                        },
                        Ok,
                    ) {
                        Ok(signature) => signature,
                        Err(error) => {
                            let error = error.with_path(&module.path);
                            return Err(
                                if !module.type_guards.iter().any(|&stmt| {
                                    stmt < statement_id
                                        && module.parsed.suite().at(stmt).is_if_stmt()
                                }) {
                                    error
                                } else {
                                    let missing_layout = error.kind.is_representation();
                                    error.classified(Kind::GuardedSignature {
                                        owner,
                                        missing_layout,
                                    })
                                },
                            );
                        }
                    };
                    // Rewriting a top-level function takes ownership of its declaration.
                    signature.plain_source_signature =
                        plain_signature && matches!(function, Declaration::Parsed(_));
                    if let Some(policy) = cached {
                        if signature.asynchronous
                            || function.node().returns().is_none()
                            || !signature.params.iter().all(|p| {
                                (function_caches::key_supported(&types, p.ty)
                                    || function_caches::record_key(&classes, p.ty))
                                    && p.default.is_none()
                                    && matches!(
                                        p.kind,
                                        ParameterKind::PositionalOnly
                                            | ParameterKind::PositionalOrKeyword
                                            | ParameterKind::KeywordOnly
                                    )
                            })
                        {
                            return Err(module.diagnostic(&function.node(), "cached functions require fixed immutable keys and an annotated synchronous result"));
                        }
                        for param in &signature.params {
                            if let Type::Class(id) = param.ty
                                && !types.hashable_key(param.ty)
                                && policy.capacity != 0
                                && let Some((owner, method)) = classes.source_method(id, "__hash__")
                                && graph.reachable_only()
                                && !graph.includes_method(owner.module, method)
                            {
                                return Err(module
                                    .diagnostic(&function.node(), "missing cache hash method")
                                    .classified(Kind::MissingMethod((
                                        owner.module,
                                        method.start(),
                                    ))));
                            }
                        }
                        classes.cached.insert(signature.id, policy);
                    }
                    if let Some(handle) = context {
                        classes.contexts.insert(signature.id, handle);
                    }
                    if let Some(element) = element {
                        if let Some(contract) = generator_contract {
                            // Preserve the source contract across the rewrite to a void frame.
                            if !inference.generics.borrow().contains_key(&signature.id) {
                                return Err(module.diagnostic(
                                    &function.node(),
                                    "generic generator needs a closed input layout",
                                ));
                            }
                            inference
                                .generics
                                .borrow_mut()
                                .insert(signature.id, contract);
                        }
                        classes.producer_items.insert(signature.id, element);
                    }
                    signatures.insert(owner, signature.clone());
                    definitions.push((module_id, function, signature));
                    callable_definitions.push(owner);
                }
                ast::StmtKind::Expr(value) => {
                    if let ast::ExprKind::StringLiteral(value) = value.value().classify() {
                        check_string(value, &module.source)
                            .map_err(|error| format!("{}:{error}", module.path.display()))?;
                    }
                }
                _ => {}
            }
        }
    }
    for (class_id, class) in classes.declarations.definitions.iter().enumerate() {
        let module_id = class.definition.module;
        let module = &graph.modules[module_id];
        for statement in class.node().body() {
            if let ast::StmtKind::Expr(value) = statement.classify()
                && let ast::ExprKind::StringLiteral(value) = value.value().classify()
            {
                check_string(value, &module.source)
                    .map_err(|error| format!("{}:{error}", module.path.display()))?;
            }
        }
        let variants = class_super::variants(&classes, class_id);
        let visible = (0..class.methods.len()).map(|index| records::MethodContext {
            class: class_id,
            receiver: class_id,
            index,
        });
        for context in visible.chain(variants) {
            let class = &classes.declarations.definitions[context.class];
            let index = context.index;
            let method = &class.methods[index];
            if class.forwarder.is_some() && method.name.as_str() == "__init__" {
                continue;
            }
            let module_id = class.method_origins[index].module;
            let module = &graph.modules[module_id];
            let kind = class.method_kinds[index];
            // property(get, set) and reflected operator aliases retain the
            // original function. Infer its arguments and return once, even
            // if only one spelling is called. An inherited alias still
            // refers to its original implementation after an override.
            let alias = match kind {
                crate::classes::MethodKind::Property
                | crate::classes::MethodKind::PropertySetter => true,
                crate::classes::MethodKind::Instance => {
                    method.name != method.function.node().name().as_str()
                }
                _ => false,
            };
            if alias
                && context.receiver == context.class
                && let Some(original) =
                    classes.methods[class_id].get(method.function.node().name().as_str())
                && let Some(owner) = original.method
                && class.method_kinds[owner.index] == crate::classes::MethodKind::Instance
                && class.method_origins[owner.index] == class.method_origins[index]
                && class.methods[owner.index].range() == method.range()
            {
                let mut alias = original.clone();
                alias.method = Some(context);
                let table = if kind == crate::classes::MethodKind::PropertySetter {
                    &mut classes.setters[class_id]
                } else {
                    &mut classes.methods[class_id]
                };
                table.insert(method.name.to_string(), alias);
                continue;
            }
            let (mut method, delegated_iterator) =
                records::executable_method(method, context, classes.declarations, graph, &types)?;
            let yielded = native_generators::method_item(
                &mut method,
                context,
                graph,
                module_id,
                &classes,
                &types,
            )?;
            let manager = contexts::prepare(
                &mut method,
                graph,
                module_id,
                classes.declarations,
                &types,
                Some(class_id),
            )?;
            let keyword_copy =
                record_inputs::copies_keywords(class.methods[index].node(), graph, module_id);
            if keyword_copy {
                let mut edit = FunctionEdit::new(method.node());
                let params = edit.source.parameters();
                let items = edit
                    .builder
                    .copy_nodes(params.items().iter().filter(|p| !p.is_kwarg()));
                edit.parameters = Some(edit.builder.add(ast::build::Parameters {
                    range: params.range(),
                    items,
                }));
                // The signature sees the proven result layout. The final
                // lowering copies storage and runs the concrete initializer.
                let receiver = params.iter_non_variadic().next().unwrap();
                let range = edit.source.range();
                let value = Some(syntax::load(
                    &mut edit.builder,
                    range,
                    receiver.name().as_str(),
                ));
                let ret: syntax::StmtId = edit
                    .builder
                    .add(ast::build::StmtReturn { range, value })
                    .into();
                edit.body = Some(edit.builder.list([ret]));
                method = edit.finish();
            }
            let (defaults, forwarded_base) = keyword_forwarding::prepare_method(
                graph,
                module_id,
                &mut method,
                context,
                &classes,
            );
            let fixed_options = (!defaults.native.is_empty()
                && method.node().parameters().last_kwarg().is_some())
            .then(|| {
                let end = method.node().parameters().iter_non_variadic().count();
                (end - defaults.native.len())..end
            });
            // A synthesized initializer has the class statement's range. Only declared
            // methods have their own source site for inference.
            let declaration = &class.methods[index];
            let plain_signature = match kind {
                crate::classes::MethodKind::Instance => fixed_frame_entry(declaration.node()),
                crate::classes::MethodKind::Class | crate::classes::MethodKind::Property => {
                    !declaration.node().is_async() && fixed_frame_parameters(declaration.node())
                }
                _ => false,
            } && class.method_origins[index] == class.definition
                && method.start() != class.node().start()
                && class.forwarder.is_none()
                && module.is_program_source()
                && defaults.forwarded.is_none();
            let mut signature = signature(
                method.node(),
                method.node().decorator_list(),
                graph,
                defaults,
                &classes,
                Some(context),
                inference,
            )
            .map_err(|error| error.with_path(&module.path))?;
            // Resolve forward annotations and receiver specialization first.
            // Every accepted caller must supply the guarded class or a subclass.
            if matches!(
                method.node().name().as_str(),
                "__eq__" | "__ne__" | "__lt__" | "__le__" | "__gt__" | "__ge__"
            ) && kind == crate::classes::MethodKind::Instance
                && class.dataclass.is_none()
                && method.node().decorator_list().is_empty()
                && !method.node().is_async()
                && method.node().parameters().len() == 2
                && signature.returns == Type::Bool
                && let Some(Parameter {
                    ty: Type::Class(other),
                    ..
                }) = signature.params.get(1)
                && let owner = class.method_origins[index]
                && let Some(&declaring) = classes.declarations.ids.get(&owner)
                && classes.declarations.subclass(*other, declaring)
                && let Some((guard, result)) =
                    crate::classes::nominal_decline(graph, owner, method.node())
            {
                graph.checked_equality_decline(owner.module, result);
                let mut edit = FunctionEdit::new(method.node());
                edit.body = Some(
                    edit.builder.copy_nodes(
                        edit.source
                            .body()
                            .iter()
                            .enumerate()
                            .filter_map(|(i, s)| (i != guard).then_some(s)),
                    ),
                );
                method = edit.finish();
            }
            if method.node().name().as_str() == "__init__" {
                if signature.returns != Type::None {
                    return Err(module.diagnostic(&method.node(), "__init__ must return None"));
                }
                if let Some(defaults) = initializer_defaults.remove(&class_id) {
                    for (index, value) in defaults {
                        let field = &class.fields[index];
                        let parameter = signature
                            .params
                            .iter_mut()
                            .skip(1)
                            .find(|parameter| parameter.name == field.name)
                            .unwrap();
                        parameter.default = if parameter.ty == value.ty {
                            Some(value)
                        } else {
                            records::field_default(field, parameter.ty, &types, &module.source)?
                        };
                    }
                }
            } else if method.node().name().as_str() == "__post_init__"
                && signature.returns != Type::None
            {
                return Err(module.diagnostic(&method.node(), "__post_init__ must return None"));
            } else if matches!(method.node().name().as_str(), "__str__" | "__repr__")
                && signature.returns != Type::Str
            {
                return Err(module.diagnostic(
                    &method.node(),
                    &format!("{} must return str", method.node().name()),
                ));
            }
            if let Some(options) = fixed_options
                && method.node().name().as_str() == "__init__"
            {
                classes.split_options.insert(signature.id, options);
                types.set_constructor_signature(
                    class_id,
                    signature.params.iter().skip(1).map(|p| p.ty).collect(),
                );
            }
            if let Some(base) = forwarded_base {
                classes.forwarded_initializers.insert(signature.id, base);
            }
            if keyword_copy {
                classes.keyword_copies.insert(signature.id);
            }
            if kind == crate::classes::MethodKind::Instance {
                let after_doc = usize::from(docstring_literal(method.node().body()).is_some());
                if module.archive.is_none()
                    && class.methods[index].node().decorator_list().is_empty()
                    && !signature.asynchronous
                    && matches!(
                        &method
                            .node()
                            .body()
                            .slice(after_doc..)
                            .as_array()
                            .map(|nodes| nodes.map(|node| node.classify())),
                        Some([ast::StmtKind::Raise(_)])
                    )
                    && !imre_ast::code_flags::is_generator(method.node().body())
                {
                    classes.nonreturning_functions.insert(signature.id);
                }
            }
            if context.receiver != context.class {
                classes.super_methods.insert(context, signature.clone());
            } else {
                let table = if kind == crate::classes::MethodKind::PropertySetter {
                    &mut classes.setters[class_id]
                } else {
                    &mut classes.methods[class_id]
                };
                table.insert(method.node().name().to_string(), signature.clone());
            }
            if let Some(handle) = manager {
                classes.contexts.insert(signature.id, handle);
            }
            if delegated_iterator {
                classes.generators.insert(signature.id);
            } else if let Some(item) = yielded {
                classes.producer_items.insert(signature.id, item);
            } else {
                signature.plain_source_signature = plain_signature;
            }
            definitions.push((module_id, method, signature));
            callable_definitions.push(class.definition);
        }
    }
    keyword_forwarding::callbacks::prepare(
        &mut classes,
        inference,
        &mut signatures,
        &mut definitions,
        &callable_definitions,
    );
    native_generators::split_row_calls(
        graph,
        &signatures,
        &mut classes,
        &mut definitions,
        &mut callable_definitions,
        inference,
    );
    inference.prepare_buffer_calls(
        &mut classes,
        &mut definitions,
        &mut callable_definitions,
        &types,
    );
    let record_factories = records::record_factories(
        &mut classes,
        &mut definitions,
        &mut callable_definitions,
        inference,
        graph,
        &types,
    )?;
    if closed_calls::has_keyword_displays(graph) {
        inference.discover_packed_arguments();
    }
    for (module, function, signature) in &mut definitions {
        let (dispatch, packed) = closed_calls::prepare(function, graph, *module);
        // Inference and final emission must see the same lexical owners.
        // Run this once, before either pass collects local definitions.
        let choices = conditional_functions::prepare(function.node());
        let cells =
            nonlocal_cells::prepare(choices.as_ref().unwrap_or(function).node()).or(choices);
        if dispatch || packed || cells.is_some() {
            signature.plain_source_signature = false;
        }
        if packed {
            inference.discover_packed_arguments();
        }
        // Discovery may need to box a concrete provider result before
        // the final body check, for instance when the callback enters
        // a dict[str, Any] passed to a second annotated function. Source
        // identity is fixed now. Targets and call ABIs are still verified
        // against the completed IR after inference.
        types.bind_function_site(
            *module,
            function.node().name().range().start().to_u32(),
            signature.id,
        );
        // Initializers and inferred returns can read a function attribute
        // before the final body pass. Only written parameter annotations can
        // supply this first round of list candidates.
        typing::collect_list_hints(
            &types,
            function.node(),
            signature,
            typing::ListHints::Declared,
        );
        // Initializers check calls before the ordinary body pass. A raise in the
        // function's outer suite prevents a normal exit unless a return bypasses it.
        if let Declaration::Parsed(source) = function
            && graph.modules[*module].is_program_source()
            && graph.session.nonreturning_function(*module, *source)
        {
            classes.nonreturning_functions.insert(signature.id);
        }
        if let Some(rewritten) = cells {
            *function = rewritten;
        }
    }
    classes.specialize_exception_tuples();
    let entry_statements = graph.modules[graph.entry].script();
    inference.solve(
        graph,
        entry_statements,
        &callable_definitions,
        &mut definitions,
        &mut signatures,
        &mut classes,
        &types,
    )?;
    for (id, methods) in classes.methods.iter().enumerate() {
        if let Some(method) = methods.get("__bool__")
            && method.returns != Type::Bool
        {
            let class = &classes.declarations.definitions[id];
            return Err(graph.modules[class.definition.module]
                .diagnostic(&class.node(), "__bool__ must return bool"));
        }
    }
    // No tentative hint is itself proof of a runtime layout. Rebuild
    // from the settled signatures before checking any lowered body.
    types.clear_function_list_hints();
    for (module, function, signature) in &definitions {
        if let Some(contract) = inference.generics.borrow().get(&signature.id) {
            contract.validate(
                signature,
                classes.producer_items.get(&signature.id).copied(),
                &types,
                graph,
                classes.declarations,
                *module,
            )?;
        }
        typing::collect_list_hints(
            &types,
            function.node(),
            signature,
            typing::ListHints::Settled,
        );
        let annotated = function
            .node()
            .parameters()
            .iter_non_variadic()
            .zip(&signature.params)
            .filter_map(|(p, inferred)| p.annotation().map(|value| (value, inferred.ty)))
            .chain(
                function
                    .node()
                    .returns()
                    .map(|value| (value, signature.returns)),
            );
        for (annotation, ty) in annotated {
            let mismatch = if let Some(definition) =
                namedtuples::annotation(graph, *module, annotation, &types)
                && types.namedtuple_definition(ty) != Some(definition)
            {
                "inferred value must be an instance of the annotated namedtuple"
            } else if graph.resolve(*module, annotation)
                == Some(Binding::Intrinsic(Intrinsic::ArgparseNamespace))
                && !matches!(ty, Type::Class(id) if classes.parsers.namespace(id))
            {
                "argparse.Namespace requires an inferred native parser namespace"
            } else {
                continue;
            };
            let diagnostic = graph.modules[*module].diagnostic(&annotation, mismatch);
            return Err(diagnostic);
        }
    }
    let entry_declarations = classes.declarations.has_class_values(graph.entry)
        || calls::has_entry_defaults(&types, graph, &signatures)
        || graph.modules[graph.entry].parsed.syntax().body().iter().any(|stmt| {
            matches!(stmt.classify(), ast::StmtKind::FunctionDef(def) if inspect::marks_function(graph, graph.entry, def))
        });
    // Inference reserves provisional helper IDs. Only the final pass may
    // associate a structural callback with a particular class identity.
    types.clear_factory_views();
    let helpers = Helpers::new(inference.len() + graph.initializer_helpers(entry_declarations));
    let globals = ModuleValues::with_guarded_helpers(graph, entry_declarations, inference.len());
    let mut initializations = Vec::new();
    let checker_for = |module| {
        Checker::new(
            graph,
            module,
            &signatures,
            &classes,
            &types,
            &helpers,
            &globals,
        )
    };
    let mut ordered_entry = None;
    for (module, range) in graph.initializers(entry_declarations) {
        let tail = graph.is_ordered_script(module, &range);
        let initialization = Initialization::lower(checker_for(module), range, true)
            .map_err(|error| error.terminal_in(graph, module))?
            .expect("a lowered initializer has checkpoints");
        if tail {
            ordered_entry = Some((initialization.function, initialization.order));
        } else {
            initializations.push(initialization);
        }
    }
    for (module, function, signature) in &definitions {
        for (i, owner, list_only) in signature.module_defaults() {
            let ty = signature.params[i].ty;
            if (list_only && types.element(ty).is_none()) || globals.settled_type(owner) != Some(ty)
            {
                return Err(graph.modules[*module].diagnostic(
                    &function.node(),
                    if list_only {
                        "a captured module default requires one stable list layout"
                    } else {
                        "a captured module default requires its exact declared layout"
                    },
                ));
            }
        }
    }
    let mut startup = Vec::new();
    if let Some(cache) = cache.as_deref_mut() {
        cache.validate_abi(&definitions, &globals);
    }
    let mut completed = Vec::new();
    let mut completed_calls = classes.nonreturning_functions.clone();
    let mut zip_sums = Vec::new();
    #[cfg(feature = "managed-dotnet")]
    let mut declaration_ranges = Vec::new();
    let mut owners = Vec::new();
    let mut call_graph = Vec::new();
    let mut binding_reads = Vec::new();
    let mut body_reports = Vec::new();
    for (module_id, source, signature) in &definitions {
        let definition = source.node();
        let mut checker = checker_for(*module_id);
        checker.nonreturning_functions = &completed_calls;
        let result = match cache.as_deref_mut().filter(|_| signature.method.is_none()) {
            Some(cache) => cache.body(checker, definition, signature),
            None => lower_body(checker, definition, signature),
        };
        let (body, sums) = match result {
            Ok(body) => body,
            Err(refusal) => {
                let report = refusal.terminal_in(graph, *module_id);
                body_reports.push(report);
                continue;
            }
        };
        if body.facts.cannot_return {
            completed_calls.insert(signature.id);
        }
        let LoweredBody { function, facts } = body;
        let FunctionFacts {
            calls,
            binding_reads: reads,
            ..
        } = facts;
        let (function, calls, reads) = if let Some(&policy) = classes.cached.get(&signature.id) {
            let raw = helpers.reserve();
            helpers.finish(
                raw,
                comprehensions::Helper {
                    module: *module_id,
                    function,
                    calls,
                    binding_reads: reads,
                    source_frame: false,
                },
            );
            types.register_cache_body(signature.id, raw, policy);
            for param in &signature.params {
                if let Type::Class(id) = param.ty
                    && !types.hashable_key(param.ty)
                    && policy.capacity != 0
                    && !classes.methods[id].get("__hash__").is_some_and(|m| {
                        m.params.len() == 1
                            && m.params[0].ty == param.ty
                            && m.returns == Type::Int
                            && !m.asynchronous
                    })
                {
                    return Err(graph.modules[*module_id].diagnostic(
                        &definition,
                        "a cache key requires a synchronous integer hash",
                    ));
                }
            }
            let mut calls = HashSet::from([raw]);
            let wrapper = function_caches::wrapper(signature, raw, &classes, policy, &mut calls);
            (wrapper, calls, HashSet::new())
        } else {
            (function, calls, reads)
        };
        if sums.len() >= 2 && !classes.cached.contains_key(&signature.id) {
            zip_sums.push((completed.len(), sums));
        }
        #[cfg(feature = "managed-dotnet")]
        declaration_ranges.push(definition.range());
        owners.push(*module_id);
        completed.push(function);
        call_graph.push(calls);
        binding_reads.push(reads);
    }
    let mut reports = body_reports.into_iter();
    if let Some(primary) = reports.next() {
        return Err(primary.with_following(reports));
    }
    let profile_sites =
        std::env::var_os("IMRE_STAGES").map(|_| typing::profile_sites(graph, &definitions));
    let mut factories = Vec::with_capacity(record_factories.len());
    for factory in record_factories {
        let module = classes.declarations.definitions[factory.class]
            .definition
            .module;
        factories.push(
            checker_for(module)
                .record_factory_body(factory)
                .map_err(|error| error.terminal_in(graph, module))?,
        );
    }
    let (mut entry, entry_order) = if let Some((entry, order)) = ordered_entry {
        (entry, Some(order))
    } else {
        let mut checker = checker_for(graph.entry);
        checker.module_scope = true;
        checker.plan_named_generators(entry_statements);
        checker.nonreturning_functions = &completed_calls;
        let mut body = Vec::new();
        let result = checker.lower_block(entry_statements, Some(&mut body));
        checker
            .finish_region(result)
            .map_err(|error| error.terminal_in(graph, graph.entry))?;
        let entry = ir::Function {
            params: Vec::new(),
            returns: Type::None,
            locals: checker.locals,
            body,
        };
        (entry, None)
    };
    let functions = &mut completed;
    let first_initializer = functions.len() + factories.len();
    debug_assert_eq!(inference.len(), first_initializer);
    let initializer_ids = first_initializer..first_initializer + initializations.len();
    let mut initialization_order = Vec::with_capacity(initializations.len());
    let module_bodies = initializations.into_iter().map(|initialization| {
        let module_id = initialization.order.module;
        let module = &graph.modules[module_id];
        initialization_order.push(initialization.order);
        comprehensions::Helper {
            module: module_id,
            function: initialization.function,
            calls: initialization.calls,
            binding_reads: HashSet::new(),
            source_frame: module.archive.is_none(),
        }
    });
    // Entry code and inactive module guards can create helpers too. Validate the
    // complete graph only after every source expression has been lowered.
    let mut python_frames: Vec<_> = owners
        .iter()
        .map(|&module| graph.modules[module].archive.is_none())
        .collect();
    for helper in factories
        .into_iter()
        .chain(module_bodies)
        .chain(helpers.take_functions())
    {
        python_frames.push(helper.source_frame);
        owners.push(helper.module);
        functions.push(helper.function);
        call_graph.push(helper.calls);
        binding_reads.push(helper.binding_reads);
    }
    // Erased callbacks are not an ABI. Bind each possible source against
    // the live arguments before validating the complete call graph.
    packed_callbacks::finish(
        &helpers,
        functions,
        &entry,
        &callable_definitions,
        &mut call_graph,
        checker_for,
    )?;
    let mut entry_operations = EntryOperations::default();
    let mut callable_targets = crate::callables::TargetCollector::default();
    let mut names = false;
    let mut generator_sites = 0;
    let mut count = false;
    let mut missing_key_types = HashSet::new();
    let mut decoded = Vec::new();
    let mut encoded = Vec::new();
    let mut record_builtin = |value: &Expr| match value.kind {
        ExprKind::Builtin(Builtin::JsonDecode(ty) | Builtin::TomlDecode(ty), _) => decoded.push(ty),
        ExprKind::Builtin(Builtin::JsonEncode(ty), _) => encoded.push(ty),
        ExprKind::Builtin(
            Builtin::DictGet | Builtin::DeleteItem | Builtin::DictPop | Builtin::ChainMapGetItem,
            ref args,
        ) if graph.reachable_only() => {
            if let [_, key] = args.as_slice() {
                missing_key_types.insert(key.ty);
            }
        }
        ExprKind::Builtin(
            Builtin::SysGetFrameModuleName | Builtin::WarningEmit { caller: true, .. },
            _,
        ) => names = true,
        ExprKind::Builtin(Builtin::SysSetRecursionLimit, _) => count = true,
        ExprKind::Builtin(Builtin::GeneratorFrameEnter(_) | Builtin::GeneratorJoin { .. }, _) => {
            generator_sites += 1
        }
        _ => {}
    };
    let mut validate_calls = |functions: &[ir::Function]| -> StdResult<(), Report> {
        // Reflection establishes the plain-callback layouts used by storage
        // validation. Otherwise collect targets during that same validation.
        let reflect = types.has_reflected_functions();
        if reflect {
            for (id, function) in functions.iter().chain([&entry]).enumerate() {
                ir::walk_expressions(&function.body, &mut |value| {
                    callable_targets.inspect(id, &types, value);
                });
            }
            typing::validate_functions(
                functions,
                &entry,
                &types,
                graph,
                &callable_definitions,
                &callable_targets,
                &classes.fields,
            )?;
        }
        let mut indirect = Vec::new();
        let mut storage = Ok(());
        let mut dictionaries = HashMap::new();
        let mut observes_reader_name = false;
        let mut function_views = callables::FunctionViews::default();
        let mut stored_callbacks = HashSet::new();
        for (id, fields) in classes.fields.iter().enumerate() {
            for (slot, &ty) in fields.iter().enumerate() {
                // The receiver-local hook proof and runtime tracing cover
                // only the direct slot. Every other storage check remains.
                if matches!(ty, Type::Callable(_)) && classes.traced.contains(&(id, slot)) {
                    continue;
                }
                stored_callbacks.extend(callables::field_signature(ty, &types));
            }
        }
        // A checked direct call supplies every formal. An uncalled declaration
        // cannot establish a container's callback ABI merely by naming the type.
        let mut uncalled = functions
            .iter()
            .enumerate()
            .filter_map(|(id, function)| {
                function
                    .params
                    .iter()
                    .any(|&slot| {
                        let ty = function.locals[slot];
                        callables::handler_signature(ty, &types)
                            .or_else(|| callables::list_signature(ty, &types))
                            .is_some_and(|item| {
                                !types.is_plain_callback(item) && !types.is_stored_factory(item)
                            })
                    })
                    .then_some(id)
            })
            .collect::<HashSet<_>>();
        for (slot, function) in functions.iter().chain([&entry]).enumerate() {
            json::check_updates(
                function,
                graph,
                owners.get(slot).copied().unwrap_or(graph.entry),
            )?;
            let mut uses_buffers = false;
            let checked = callables::validate_storage(
                function,
                &types,
                &mut dictionaries,
                &mut stored_callbacks,
                |value| {
                    uses_buffers |= numeric::is_buffer(value.ty);
                    match &value.kind {
                        ExprKind::Call(id, _) if !uncalled.is_empty() => {
                            uncalled.remove(id);
                        }
                        _ => {}
                    }
                    if matches!(value.kind, ExprKind::Builtin(Builtin::BinaryReaderName, _)) {
                        observes_reader_name = true;
                    }
                    function_views.record(value);
                    if !reflect {
                        callable_targets.inspect(slot, &types, value);
                    }
                    record_builtin(value);
                    entry_operations.record(value);
                    if let Some(calls) = call_graph.get_mut(slot) {
                        if let Some(targets) = globals.invoked_functions(value) {
                            calls.extend(targets.iter().copied());
                        } else if let Some(signature) = callables::invoked_signature(value) {
                            indirect.push((slot, signature));
                        }
                    }
                },
            );
            storage = storage.and(checked);
            if uses_buffers {
                let module = owners.get(slot).copied().unwrap_or(graph.entry);
                numeric::validate(function, &graph.modules[module])?;
            }
        }
        // An invalid coroutine adapter precedes a storage error anywhere in the program.
        callable_targets.deduplicate();
        callables::validate_targets(functions, &types, &callable_targets.constructed)?;
        storage?;
        let plain_source = |id: usize| {
            callable_definitions
                .get(id)
                .and_then(|definition| signatures.get(definition))
                .is_some_and(|signature| signature.id == id && !signature.asynchronous)
                && types.cache_adapter(id).is_none()
        };
        function_views.verify(&callable_targets, plain_source, |id| {
            callable_definitions
                .get(id)
                .and_then(|d| signatures.get(d))
                .is_some_and(|sig| {
                    sig.id == id && sig.params.iter().all(|p| p.kind.accepts_positional())
                })
        })?;
        if observes_reader_name {
            reader_names::validate(functions, &entry, &types, plain_source)?;
        }
        // A new function record is created on each execution of a local
        // definition. With no captures its data ownership is as acyclic
        // as a plain source function. Do not grant it the global singleton
        // guarantees used by erased values, metadata and dictionaries.
        let unbound = helpers.unbound_locals.borrow();
        if !uncalled.is_empty()
            || stored_callbacks.into_iter().any(|ty| {
                !types.is_stored_factory(ty)
                    && !callable_targets
                        .only_plain_sources(ty, |id| plain_source(id) || unbound.contains(&id))
            })
            || dictionaries.into_iter().any(|(ty, writes)| {
                if !writes.needs_targets || types.is_stored_factory(ty) {
                    return false;
                }
                // Constructor views have a fixed native entry and no bound
                // receiver. Only the exact registered ABI is safe to store.
                !writes.display
                    || !callable_targets.plain_sources(ty, |id| {
                        plain_source(id) || types.constructor_key(id, ty).is_some()
                    })
            })
        {
            return Err("callable values cannot be stored in containers or tuples".into());
        }
        for (slot, signature) in indirect {
            if let Some(targets) = callable_targets.constructed.get(&signature) {
                call_graph[slot].extend(targets.iter().map(|target| target.function));
            }
        }
        globals.validate_initializers(
            functions[initializer_ids.clone()]
                .iter()
                .zip(&initialization_order)
                .chain(entry_order.as_ref().map(|order| (&entry, order))),
            graph,
            functions,
            &binding_reads,
            &callable_definitions,
            &callable_targets.constructed,
        )?;
        Ok(())
    };
    dataclass_values::validate_uses(&deferred_equality, &classes, graph, functions, &entry)?;
    validate_calls(functions)?;
    let functions = &mut completed;
    python_frames.push(true); // The program entry runs a Python module body.
    let source_functions = python_frames.iter().filter(|&&frame| frame).count();
    // Even a small call graph can exceed the recursion limit when it contains a cycle.
    let recursive_functions = recursive_call_entries(&call_graph);
    let track_frames = names
        || count
        || source_functions + generator_sites > 1000
        || !recursive_functions.is_empty();
    if generator_sites != 0 {
        for function in functions.iter_mut().chain([&mut entry]) {
            ir::walk_expressions_mut(&mut function.body, &mut |value| match value.kind {
                ExprKind::Builtin(
                    Builtin::GeneratorFrameEnter(_) | Builtin::GeneratorFrameLeave,
                    _,
                ) if !track_frames => value.kind = ExprKind::None,
                ExprKind::Builtin(Builtin::GeneratorJoin { .. }, _) => {
                    row_joins::resolve_generator(value, &mut function.locals, track_frames)
                }
                _ => {}
            });
        }
    }
    if !missing_key_types.is_empty()
        && let Some(implicit_methods) = implicit_methods
    {
        let before = implicit_methods.len();
        classes.missing_key_reprs(missing_key_types, implicit_methods);
        if implicit_methods.len() != before && cache.is_none() {
            return Ok(None);
        }
    }
    let json_records = json::schemas(graph, &classes, &types, &decoded, &encoded)?;
    let functions = &mut completed;
    // Fusing adjacent sums also inlines their generator bodies and scalar calls.
    if !track_frames && !zip_sums.is_empty() {
        for (id, sums) in zip_sums {
            zip_sums::fuse(functions, id, &sums);
        }
        // Fusion can replace checked operands. Frame markers carry no operands.
        entry_operations = EntryOperations::default();
        callable_targets = crate::callables::TargetCollector::default();
        for (id, function) in functions.iter().chain([&entry]).enumerate() {
            ir::walk_expressions(&function.body, &mut |expr| {
                entry_operations.record(expr);
                callable_targets.inspect(id, &types, expr);
            });
        }
    }
    if let Some(cache) = cache {
        cache.finish(&types);
    }
    check_entry(graph, functions, &entry, entry_operations)?;
    let mut functions = completed;
    // Checkpoints above refer to the source operations. Insert native startup
    // bookkeeping into these same bodies only after their source order is checked.
    globals.guard_repeated_initializers(&mut functions, &owners);
    for id in initializer_ids {
        let module_id = owners[id];
        let module = &graph.modules[module_id];
        if module.archive.is_some() {
            let prefix = Statement::Expr(Expr {
                ty: Type::None,
                kind: ExprKind::Builtin(
                    Builtin::ExtensionImport(module.name.rsplit('.').next().unwrap().to_owned()),
                    vec![],
                ),
            });
            functions[id].body.insert(0, prefix);
        }
        if !graph.guarded_initializer(module_id) {
            startup.push(module_values::initializer_call(id));
        }
    }
    entry.body.splice(..0, startup);
    let source_frames = if track_frames {
        python_frames
            .iter()
            .copied()
            .zip(owners.iter().copied().chain([graph.entry]))
            .map(|(frame, module)| {
                frame.then(|| {
                    if names {
                        ir::SourceFrame::Module(if module == graph.entry {
                            "__main__".to_owned()
                        } else {
                            graph.modules[module].name.clone()
                        })
                    } else {
                        ir::SourceFrame::Depth
                    }
                })
            })
            .collect()
    } else {
        Vec::new()
    };
    classes.finish_attribute_layouts(&types);
    globals
        .class_data
        .borrow_mut()
        .extend_layouts(&mut classes.fields);
    let mut globals = globals.into_types();
    types.reserve_constructor_globals(&mut globals, &callable_targets.constructors);
    warnings::warn_factory_invocations(
        graph,
        classes.declarations,
        &types,
        &callable_targets,
        &mut functions,
        &owners,
        &mut entry,
    )?;
    callable_targets.keep_source_frames(python_frames);
    let mut lowered = (
        ir::Module {
            policy: graph.policy,
            command_flags: graph
                .command_startup
                .as_ref()
                .map(|(flags, _)| flags.clone()),
            class_metadata: dataclass_values::metadata(&classes, graph),
            class_fields: classes.fields,
            types,
            json_records,
            globals,
            source_frames,
            recursive_functions,
            functions,
            entry,
        },
        owners,
    );
    // Unknown callable entry, a mutable recursion limit, generators and
    // stack observers all require the original frame policy. Display hooks
    // are known entry points even if a runtime formatter makes the call.
    if !graph.plain_native
        && !names
        && !count
        && generator_sites == 0
        && source_functions <= 1000
        && !lowered.0.recursive_functions.is_empty()
        && callable_targets.constructed.is_empty()
        && graph.modules.iter().all(|m| m.archive.is_none())
    {
        let hooks = lowered
            .0
            .class_metadata
            .iter()
            .flat_map(|m| [m.repr_method, m.str_method])
            .flatten();
        let requirements = recursion_frames(&call_graph, &lowered.0.recursive_functions, hooks);
        // Helpers remain frameless. The separate module entry stays checked.
        for (frame, required) in lowered.0.source_frames.iter_mut().zip(requirements) {
            if frame.is_some() {
                *frame = required;
            }
        }
    }
    complex::finish(&mut lowered.0)?;
    Ok(Some(crate::FixedProgram {
        ir: lowered,
        profile_sites,
        #[cfg(feature = "managed-dotnet")]
        declaration_ranges,
        callables: callable_targets,
    }))
}

#[derive(Default)]
struct EntryOperations {
    orders_strings: bool,
    creates_character: bool,
    required_stdout: bool,
    nullable_stdout: bool,
}

impl EntryOperations {
    fn record(&mut self, expr: &Expr) {
        match &expr.kind {
            ExprKind::Builtin(Builtin::Chr, _) => self.creates_character = true,
            ExprKind::Builtin(Builtin::SysStdout, _) => {
                self.required_stdout |= expr.ty == Type::TextIO;
            }
            ExprKind::Builtin(Builtin::SysStdoutSet, args) => {
                self.nullable_stdout |= matches!(args[0].ty, Type::None | Type::Optional(_));
            }
            ExprKind::Compare(values, operators) => {
                self.orders_strings |= values.iter().zip(operators).any(|(value, op)| {
                    matches!(value.ty, Type::Str | Type::StrLiteral(_))
                        && !matches!(op, CmpOp::Eq | CmpOp::NotEq)
                });
            }
            _ => {}
        }
    }
}

/// Decide startup from the checked operations before inserting native instructions.
fn check_entry(
    graph: &SourceGraph,
    functions: &[ir::Function],
    entry: &ir::Function,
    operations: EntryOperations,
) -> StdResult<(), Report> {
    // The original stdout is a live stream. Deletion raises on lookup.
    // Any nullable store, including one in a captured callback, invalidates
    // an implicit non-null read elsewhere in the closed program.
    if operations.required_stdout && operations.nullable_stdout {
        return Err(Report::plain(
            " Imre: sys.stdout can be None here. Bind the stream locally and check it before passing it to a required parameter".to_owned(),
        )
        .with_path(&graph.modules[graph.entry].path)
        .classified(Kind::UnsupportedRepresentation));
    }
    if operations.orders_strings && operations.creates_character {
        let mut code_points = Vec::new();
        for function in functions.iter().chain([entry]) {
            ir::walk_expressions(&function.body, &mut |expr| {
                if let ExprKind::Builtin(Builtin::Chr, args) = &expr.kind {
                    code_points.push(&args[0]);
                }
            });
        }
        let ranges = crate::ranges::analyze_functions(functions.iter().chain([entry]));
        if code_points.into_iter().any(|value| {
            ranges
                .integer(value)
                .is_none_or(|range| range.min <= 0xdfff && range.max >= 0xd800)
        }) {
            return Err(Report::plain(
                " Imre: cannot order strings from chr() with possible surrogate values. Exclude code points U+D800 through U+DFFF".to_owned(),
            )
            .with_path(&graph.modules[graph.entry].path)
            .classified(Kind::UnsupportedRepresentation));
        }
    }
    Ok(())
}

#[derive(Clone)]
struct LoweredBody {
    function: ir::Function,
    facts: FunctionFacts,
}

#[derive(Clone)]
struct FunctionFacts {
    cannot_return: bool,
    calls: HashSet<usize>,
    binding_reads: HashSet<DefinitionId>,
    default_reads: Option<Vec<caller_cache::DefaultId>>,
}

type CompletedBody = (LoweredBody, HashMap<usize, zip_sums::Sum>);
type BodyResult = StdResult<CompletedBody, Failure>;
type FunctionDefinition<'a> = (ModuleId, Declaration<'a>, Signature);

fn lower_body(
    mut checker: Checker<'_>,
    definition: ast::StmtFunctionDef<'_>,
    signature: &Signature,
) -> BodyResult {
    #[cfg(test)]
    caller_cache::record_lowering(definition.name().as_str());
    let module = &checker.graph.modules[checker.module];
    let classes = checker.classes;
    let types = checker.types;
    checker.frame = LexicalFrame::Named(definition.name().id().into());
    checker.interactive_names =
        module.is_doctest_case() && definition.name().as_str() == "_run_case";
    let mut params = Vec::new();
    checker.bind_function_signature(definition, signature, |slot| params.push(slot))?;
    if !checker.graph.plain_native {
        checker.joined_lines = joined_lines::find(definition.body());
        checker.consuming_lists = consuming_lists::find(definition.body(), &checker);
    }
    let statements = checker.function_statements(definition);
    let mut cannot_return = false;
    let (mut body, falls_through) = if module.archive.is_some() {
        let args = params.iter().map(|&slot| checker.local(slot)).collect();
        let kind = |ty| {
            crate::extension_calls::kind(types, ty).ok_or_else(|| error(
                &module.source,
                &definition,
                "native declarations support None, int, str, bytes, str | bytes, list[int], and Callable[[int], int]",
            ))
        };
        let call = Builtin::ExtensionCall {
            module: module.name.rsplit('.').next().unwrap().to_owned(),
            method: definition.name().to_string(),
            kinds: signature
                .params
                .iter()
                .map(|p| kind(p.ty))
                .collect::<StdResult<_, _>>()?,
            result_kind: kind(signature.returns)?,
            origin: None,
        };
        (
            vec![Statement::Return(Expr {
                ty: signature.returns,
                kind: ExprKind::Builtin(call, args),
            })],
            false,
        )
    } else if classes.keyword_copies.contains(&signature.id) {
        let class = signature.method.unwrap().class;
        checker.source_reads().visit_body(definition.body());
        let value = checker.dispatch_record(
            class,
            checker.local(params[0]),
            &definition,
            |checker, class, receiver| {
                checker.copy_with_keywords(class, receiver, Default::default(), &definition)
            },
        )?;
        (vec![Statement::Return(value)], false)
    } else if signature.method.is_some_and(|m| {
        definition.name().as_str() == "__post_init__"
            && checker.normalized_record_input(m.class).is_some()
    }) {
        // The generated initializer stores the normalized field on all input paths.
        (vec![], true)
    } else {
        let mut body = Vec::new();
        let result = checker.function_body(definition, statements, Some(&mut body));
        match result {
            Ok(falls) => {
                cannot_return = checker.checked_call_cannot_return(definition, falls);
                (body, falls)
            }
            Err(failure) => return checker.finish_region(Err(failure)),
        }
    };
    if let Some(context) = signature.method
        && context.generated_initializer(classes.declarations)
        && let Some(post) = classes.methods[context.class].get("__post_init__")
    {
        checker.calls.insert(post.id);
        body.push(Statement::Expr(Expr {
            ty: Type::None,
            kind: ExprKind::Call(
                post.id,
                ir::CallArgs::positional(vec![checker.local(params[0])]),
            ),
        }));
    }
    checker.finish_region(Ok(()))?;
    if let Some(annotation) = definition.returns()
        && nonreturning_annotation(checker.graph, checker.module, annotation)
        && (falls_through || checker.explicit_return)
    {
        return Err(error(
            &module.source,
            &annotation,
            "a NoReturn or Never function cannot complete normally",
        ));
    }
    if falls_through {
        match checker.returns {
            Type::None => {}
            ty @ Type::Optional(_) => body.push(Statement::Return(Expr::absent(ty))),
            _ => {
                return Err(error(
                    &module.source,
                    &definition,
                    "not every path returns the declared type",
                ));
            }
        }
    }

    if classes.generators.contains(&signature.id) {
        body = checker.generator_body(body);
    }
    Ok(checker.completed_body(params, body, cannot_return))
}

fn nonreturning_annotation(graph: &SourceGraph, module: ModuleId, value: ast::Expr<'_>) -> bool {
    matches!(
        graph.resolve_type(module, value),
        Some(Binding::Intrinsic(Intrinsic::Declaration(
            "typing.NoReturn" | "typing.Never"
        )))
    )
}

fn signature(
    function: ast::StmtFunctionDef<'_>,
    decorators: ast::NodeList<'_, ast::kind::Decorator>,
    graph: &SourceGraph,
    defaults: keyword_forwarding::Defaults,
    class_info: &ClassInfo,
    method: Option<records::MethodContext>,
    inference: &inference::Inference,
) -> StdResult<Signature, Report> {
    let classes = class_info.declarations;
    let types = class_info.types;
    let module = defaults.module;
    let source = &graph.modules[module].source;
    let owner = method.map(|context| context.receiver);
    let receiver = method
        .filter(|context| {
            matches!(
                context.kind(classes),
                crate::classes::MethodKind::Instance
                    | crate::classes::MethodKind::Property
                    | crate::classes::MethodKind::PropertySetter
            )
        })
        .map(|context| classes.instance(context.receiver));
    // The class collector has already resolved method decorators to their descriptor kinds.
    if function.type_params().is_some() || (method.is_none() && !decorators.is_empty()) {
        return Err(Report::at(
            source,
            &function,
            "decorators and type parameters are unsupported",
        ));
    }
    let mut params = Vec::new();
    let mut parameter_types = Vec::new();
    let mut parameter_declarations = Vec::new();
    let mut declare = |index: usize,
                       module: ModuleId,
                       annotation: Option<ast::Expr<'_>>,
                       module_default: Option<DefinitionId>,
                       implicit: Option<ParameterOrigin>| {
        let origin = if let Some(annotation) = annotation
            && (graph.modules[module].is_program_source() || module_default.is_some())
        {
            // Keep a package default's binding even when the application
            // does not enforce that package's written parameter contract.
            ParameterOrigin::Source {
                declaration: TypeDeclaration {
                    module,
                    annotation: annotation.range(),
                },
                checks_calls: graph.modules[module].checks_source_contracts(),
                module_default,
            }
        } else if let Some(origin) = implicit {
            origin
        } else {
            return;
        };
        parameter_declarations.resize(index + 1, ParameterOrigin::Unspecified);
        parameter_declarations[index] = origin;
    };
    let positional_contract = graph.modules[module]
        .implementation_stub()
        .filter(|_| method.is_none())
        .and_then(|stub| graph.session.positional_contract(stub, function, types));
    let mut generics = if positional_contract.is_none()
        && defaults.forwarded.is_none()
        && defaults.native.is_empty()
        && !function.is_async()
        && graph.modules[module].archive.is_none()
    {
        match method {
            None => function_generics::Contract::discover(graph, module, function),
            Some(m)
                if m.kind(classes) == crate::classes::MethodKind::Instance
                    && !function.name().as_str().starts_with("__") =>
            {
                let origin = classes.definitions[m.class].method_origins[m.index];
                function_generics::Contract::method(graph, origin, function).unwrap_or_default()
            }
            _ => function_generics::Contract::default(),
        }
    } else {
        function_generics::Contract::default()
    };
    if positional_contract.is_none()
        && defaults.forwarded.is_none()
        && defaults.native.is_empty()
        && !function.is_async()
        && graph.modules[module].archive.is_none()
    {
        generics.collect_callbacks(graph, module, function);
    }
    let mut none_defaults = Vec::new();
    let mut sequence_parameters = Vec::new();
    let mut document_parameters = Vec::new();
    let native_start = function.parameters().iter_non_variadic().count() - defaults.native.len();
    for (index, parameter) in function.parameters().iter_non_variadic().enumerate() {
        if index >= native_start {
            let native = &defaults.native[index - native_start];
            debug_assert_eq!(parameter.name().as_str(), native.name);
            parameter_types.push(Some(native.ty));
            params.push(native.clone());
            continue;
        }
        let origin = defaults
            .forwarded
            .filter(|(first, _)| index >= *first)
            .map(|(_, id)| id);
        let module = origin
            .or_else(|| {
                owner.and_then(|id| {
                    let record = &classes.definitions[id];
                    (record.generated_initializer && function.name().as_str() == "__init__")
                        .then(|| {
                            record
                                .fields
                                .iter()
                                .find(|field| field.name == parameter.name().as_str())
                        })
                        .flatten()
                        .map(|field| field.module)
                })
            })
            .unwrap_or(module);
        let source = origin.map_or(source, |id| &graph.modules[id].source);
        let sequence = parameter.annotation().is_some_and(|value|
            matches!(value.classify(), ast::ExprKind::Subscript(subscript) if annotations::sequence_annotation(graph.resolve_type(module, subscript.value()))));
        let empty_sequence = sequence
            && matches!(parameter.default().map(|node|node.classify()), Some(ast::ExprKind::Tuple(tuple)) if tuple.elts().is_empty());
        let empty_iterable = matches!(parameter.default().map(|node|node.classify()),
            Some(ast::ExprKind::Tuple(tuple)) if tuple.elts().is_empty())
            && matches!(parameter.annotation().map(|node|node.classify()), Some(ast::ExprKind::Subscript(sub))
                if graph.resolve_type(module, sub.value()) == Some(Binding::Intrinsic(Intrinsic::Iterable)));
        let default = parameter.default().map(|value| {
            graph
                .earlier_initializer(module, value)
                .filter(|expr| expr.is_literal_expr())
                .unwrap_or(value)
        });
        let capture = method.filter(|_| origin.is_none()).and_then(|context| {
            let class = &classes.definitions[context.class];
            let crate::classes::MethodSource::Parsed(parsed, _) =
                &class.methods[context.index].function
            else {
                return None;
            };
            let value = graph.session.class_assignment_value(
                class.method_origins[context.index],
                default?,
                parsed,
            )?;
            let value = calls::scalar_literal(value, source).ok()?;
            (value.tagged_integer_literal().is_some()
                || matches!(value.ty, Type::Str | Type::Bool | Type::None))
            .then_some(value)
        });
        let binding = default
            .filter(|_| capture.is_none())
            .and_then(|value| graph.resolve(module, value));
        let sentinel = binding == Some(Binding::Intrinsic(Intrinsic::InspectSentinel));
        let class_default = parameter.default().and_then(|value| {
            let Some(Binding::Definition(id)) = binding else {
                return None;
            };
            classes
                .ids
                .get(&id)
                .copied()
                .filter(|_| graph.session.captures_class(module, value, id))
        });
        let mut fixed_default = match binding {
            Some(Binding::Intrinsic(Intrinsic::Fnmatch(ir::FnmatchOperation::Match {
                normcase,
            }))) => Some(fnmatch::function(types, normcase)),
            Some(Binding::Intrinsic(Intrinsic::WrapperAttributes(fields))) => {
                Some(functools::wrapper_attributes(fields, types))
            }
            _ if default.is_some_and(ast::Expr::is_lambda_expr) => {
                return Err(Report::at(
                    source,
                    &default.unwrap(),
                    "a lambda cannot be stored as a function default. Pass a named function explicitly",
                ));
            }
            _ => capture.or_else(|| enums::member_default(graph, module, classes, default?)),
        };
        let annotation = parameter.annotation().filter(|value| {
            graph.resolve(module, *value) != Some(Binding::Intrinsic(Intrinsic::ArgparseNamespace))
                && namedtuples::annotation(graph, module, *value, types).is_none()
                && !(method.is_none()
                    && parameter.default().is_none()
                    && origin.is_none()
                    && function.decorator_list().is_empty()
                    && numeric_protocols::structural_input(graph, module, *value))
        });
        let stub = positional_contract
            .as_ref()
            .and_then(|arguments| arguments.get(index))
            .copied();
        let module_list = if method.is_none()
            && graph.modules[module].is_program_source()
            && parameter.annotation().is_none()
            && stub.is_none()
            && origin.is_none()
            && function.decorator_list().is_empty()
            && let Some(Binding::Value(id)) = binding
            && let Some(value @ ast::ExprKind::Name(_)) = default.map(|node| node.classify())
            && calls::stable_default(graph, module, function, value.view(), id)
        {
            Some(id)
        } else {
            None
        };
        let ty = if generics.input(index) {
            matches!(
                default.map(|node| node.classify()),
                Some(ast::ExprKind::NoneLiteral(_))
            )
            .then_some(Type::None)
        } else if index == 0
            && method.is_some_and(|m| m.kind(classes) == crate::classes::MethodKind::Class)
        {
            Some(Type::BuiltinClass)
        } else if let Some(receiver) = receiver
            && index == 0
        {
            if let Some(declared) = parameter.annotation()
                && annotation_in_class(declared, graph, module, classes, types, owner)? != receiver
            {
                return Err(Report::at(
                    source,
                    &parameter,
                    "self annotation must name its exact class",
                ));
            }
            Some(receiver)
        } else if index == 1
            && matches!(function.name().as_str(), "__eq__" | "__ne__")
            && owner.is_some_and(|id| {
                classes.definitions[id]
                    .concrete_methods
                    .contains(function.name().as_str())
                    && classes.definitions[id].dataclass.is_none()
            })
        {
            // This closed specialization accepts the exact receiver class only.
            receiver
        } else if matches!(
            function.name().as_str(),
            "__lt__" | "__le__" | "__gt__" | "__ge__"
        ) && receiver.is_some()
            && index == 1
            && annotation.is_none()
        {
            receiver
        } else {
            annotation.map(|value| {
                // An empty tuple is one valid iterable owner. Preserve its
                // identity and permit the same closed alternatives as Collection.
                if empty_iterable && let ast::ExprKind::Subscript(sub) = value.classify() {
                    let item = annotation_in_class(sub.slice(), graph, module, classes, types, owner)?;
                    if collection_layout(types, item) {
                        return Ok(types.collection(item));
                    }
                }
                    if let ast::ExprKind::Subscript(sequence) = value.classify()
                        && (annotations::sequence_annotation(graph.resolve_type(module, sequence.value()))
                            || (method.is_none() && parameter.default().is_none()
                                && graph.resolve_type(module, sequence.value())==Some(Binding::Intrinsic(Intrinsic::Iterable))
                                && sequences::iteration_only(graph, module, function, parameter.name().as_str())))
                    {
                        let tuple_reads = sequences::check_reads(
                            function,
                            parameter.name().as_str(),
                            empty_sequence,
                            (method.filter(|_| parameter.default().is_none()), classes),
                            graph,
                            module,
                            source,
                        )?;
                        let element = annotation_in_class(
                            sequence.slice(),
                            graph,
                            module,
                            classes,
                            types,
                            owner,
                        )?;
                        let list = types.list(element);
                        // A method on a standalone leaf has the same single
                        // parameter layout as an ordinary source function.
                        // Shared override signatures keep their declared ABI.
                        let direct = method.is_none_or(|m| {
                            m.kind(classes) == crate::classes::MethodKind::Instance
                                && classes.definitions[m.class].bases.is_empty()
                                && !class_info.has_concrete_subclasses(m.class)
                                && !function.name().as_str().starts_with("__")
                        });
                        // A method reached via several receiver classes needs a
                        // common signature. Keep the physical owner in its tag
                        // for read-only arguments, including static overrides.
                        let shared = method.is_some_and(|m| {
                            element == Type::Str
                                || (classes.definitions[m.class].initializer != Some(m.index)
                                    && matches!(element, Type::Class(_))
                                    && !types.is_value_struct(element))
                        });
                        if matches!(tuple_reads, sequences::Layout::PreserveOwner) ||
                            (matches!(tuple_reads, sequences::Layout::ListOrTuple) && parameter.default().is_none() && (direct || shared)) {
                            return Ok(types.sequence_union(list));
                        }
                        if matches!(tuple_reads, sequences::Layout::Specialize) && parameter.default().is_none() {
                            if direct {
                                sequence_parameters.push((index, list));
                            } else if shared {
                                return Ok(types.sequence_union(list));
                            } else if method.is_some_and(|m| classes.definitions[m.class].initializer == Some(m.index))
                            {
                                // An initializer is bound to its lexical class.
                                // Its parent can receive either original owner.
                                if types.class_selector(element) {
                                    return Ok(types.class_sequence(list));
                                }
                                if matches!(element, Type::Class(_)) {
                                    sequence_parameters.push((index, list));
                                    return Ok(types.sequence_union(list));
                                }
                            }
                        }
                        Ok(list)
                    } else if let Some(layout) = documents::annotation(graph, module, value) {
                        document_parameters.push(index);
                        Ok(if layout == documents::LIST {
                            types.list(Type::ObjectValue)
                        } else {
                            Type::ObjectValue
                        })
                    } else {
annotation_in_class(value, graph,module,classes,types,owner)
                    }
                })
                .or_else(|| stub.map(Ok))
                .or_else(|| default
                    .filter(|_| module_list.is_none())
                    .filter(|value| !empty_sequence && !matches!(value.classify(), ast::ExprKind::Dict(dict) if dict.items().is_empty() && parameter.annotation().is_some()))
                    .map(|value| {
                        if sentinel {
                            Ok(Type::PlainObject)
                        } else if let Some(class) = class_default {
                            record_constructor_type(class, value, graph, source, classes, types, 0)
                        } else if let Some(default) = &fixed_default {
                            Ok(default.ty)
                        } else {
                            Ok(fixed_default.insert(calls::scalar_literal(value, source)?).ty)
                        }
                    }))
                .transpose()?
        };
        let ty = if ty == Some(Type::FunctionValue)
            && method.is_none()
            && default.is_none()
            && parameter.annotation().is_some()
        {
            typing::guarded_callable(class_info, module, function, parameter.name().as_str()).or(ty)
        } else {
            ty
        };
        if ty == Some(Type::None)
            && (parameter.annotation().is_none() || generics.input(index))
            && matches!(
                default.map(|node| node.classify()),
                Some(ast::ExprKind::NoneLiteral(_))
            )
        {
            none_defaults.push(index);
        }
        // Bind TOML-hashed records in the same representation as their
        // fields so alias checks see the original operand at the call site.
        let ty = if ty == Some(Type::JsonObject)
            && method.is_some_and(|m| {
                m.generated_initializer(classes) && classes.definitions[m.class].toml_hash
            }) {
            Some(documents::MAP)
        } else {
            ty
        };
        if ty == Some(Type::JsonObject) {
            document_parameters.push(index);
        }
        parameter_types.push(ty);
        // Unresolved types exist only in the discarded discovery pass. solve()
        // fills every slot before ordinary lowering can construct executable IR.
        let ty = ty.unwrap_or(Type::None);
        let kind = ParameterKind::fixed(function.parameters(), index);
        // A default expression is evaluated once at definition time. Reuse a
        // module slot only with a single dominating binding and an exact ABI.
        // Existing definition-time captures may intentionally use a view.
        let module_default = if annotation.is_some()
            && origin.is_none()
            && fixed_default.is_none()
            && let Some(Binding::Value(id)) = binding
            && let Some(value @ ast::ExprKind::Name(_)) = default.map(|node| node.classify())
            && !(method.is_none() && calls::captured_default(types, ty, value.view()))
            && calls::stable_default(graph, module, function, value.view(), id)
        {
            Some(id)
        } else {
            None
        };
        let default = default
            .filter(|_| module_list.is_none() && module_default.is_none())
            .filter(|value| {
                !(method.is_none()
                    && origin.is_none()
                    && parameter.annotation().is_some()
                    && function.decorator_list().is_empty()
                    && calls::captured_default(types, ty, *value))
            })
            .map(|value| {
                if let Some((key, field)) = types.read_only_entries(types.payload(ty).unwrap_or(ty))
                    && matches!(value.classify(), ast::ExprKind::Dict(d) if d.items().is_empty())
                {
                    // The read-only surface exposes neither identity nor mutation.
                    let empty = Expr {
                        ty: types.dict(key, field),
                        kind: ExprKind::Dict(Vec::new()),
                    };
                    let view = Expr {
                        ty: types.payload(ty).unwrap_or(ty),
                        kind: ExprKind::Builtin(Builtin::DictAsBase, vec![empty]),
                    };
                    Ok(if ty == view.ty {
                        view
                    } else {
                        Expr {
                            ty,
                            kind: ExprKind::Present(Box::new(view)),
                        }
                    })
                } else if matches!(value.classify(), ast::ExprKind::Tuple(tuple) if tuple.elts().is_empty())
                    && let Some(item) = types.sequence_tuple_element(ty)
                    && let Some(ast::ExprKind::Subscript(sub)) = parameter.annotation().map(|node|node.classify())
                    && (empty_sequence
                        || empty_iterable
                        || annotations::collection_annotation(
                            graph.resolve_type(module, sub.value()),
                        ))
                {
                    // An empty tuple is observable if the default is forwarded
                    // or returned. Use the same tuple view as an explicit ().
                    let empty = Expr {
                        ty: types.tuple(Vec::new()),
                        kind: ExprKind::Tuple(Vec::new()),
                    };
                    let tuple = Expr {
                        ty: types.var_tuple(item),
                        kind: ExprKind::Builtin(Builtin::RecordView, vec![empty]),
                    };
                    Ok(Expr {
                        ty,
                        kind: ExprKind::Builtin(Builtin::UnionInject, vec![tuple]),
                    })
                } else if empty_sequence {
                    // The read-only Sequence contract makes its empty backing list unobservable.
                    Ok(Expr {
                        ty,
                        kind: ExprKind::List(Vec::new()),
                    })
                } else if ty == Type::PlainObject && sentinel {
                    Ok(inspect::sentinel())
                } else if let Some(class) = class_default {
                    // Record the declaration-time identity. Constructor adapters require the
                    // checked initializer and are created by the ordinary call binder.
                    if ty != Type::BuiltinClass && types.constructor_base(ty) != Some(class) {
                        return Err(Report::at(source, &value, "default requires its exact type"));
                    }
                    Ok(records::class_object(graph, &classes.definitions[class]))
                } else if let Some(default) = fixed_default {
                    // A sealed member is a process-wide singleton. The data
                    // arm must retain its nominal tag even when None and a
                    // callable are also admitted at the parameter boundary.
                    if matches!(
                        default.ty,
                        Type::Enum(_) | Type::IntEnum(_) | Type::StrEnum(_)
                    ) && types.payload(ty) == Some(default.ty)
                    {
                        return Ok(Expr {
                            ty,
                            kind: ExprKind::Present(Box::new(default)),
                        });
                    }
                    if matches!(default.ty, Type::Enum(_)) {
                        if ty == Type::ObjectValue {
                            return Ok(default.into_object_value());
                        }
                        if types.value_callback(ty).is_some() {
                            return Ok(Expr {
                                ty,
                                kind: ExprKind::Builtin(
                                    Builtin::UnionInject,
                                    vec![default.into_object_value()],
                                ),
                            });
                        }
                    }
                    if default.ty != ty {
                        return Err(Report::at(source, &value, "default requires its exact type"));
                    }
                    Ok(default)
                } else {
                    calls::scalar_default(value, ty, types, source).map_err(Into::into)
                }
            })
            .transpose()?;
        declare(
            params.len(),
            module,
            annotation,
            module_default,
            if parameter.annotation().is_some() {
                None
            } else if stub.is_some() {
                Some(ParameterOrigin::Stub)
            } else if let Some(id) = module_list {
                Some(ParameterOrigin::ModuleList(id))
            } else if graph.modules[module].is_program_source()
                && (index != 0
                    || method.is_none_or(|m| m.kind(classes) == crate::classes::MethodKind::Static))
            {
                Some(ParameterOrigin::Inferred)
            } else {
                None
            },
        );
        params.push(Parameter {
            name: parameter.name().to_string(),
            ty,
            kind,
            default,
            sign_only: ty == Type::Float
                && parameter.annotation().is_some()
                && only_compares_zero(function.body(), parameter.name().as_str()),
        });
    }
    let pack_element = |annotation: ast::Expr<'_>| match annotation_in_class(
        annotation, graph, module, classes, types, owner,
    ) {
        Err(_)
            if graph.resolve_type(module, annotation)
                == Some(Binding::Intrinsic(Intrinsic::Any)) =>
        {
            Ok(Type::ObjectValue)
        }
        layout => layout,
    };
    let mut can_borrow_pack = false;
    if let Some(pack) = function.parameters().first_vararg() {
        // Annotated packs use homogeneous storage. Without an annotation a direct
        // call can instead determine the exact (possibly heterogeneous) tuple.
        let layout = if let Some(annotation) = pack.annotation() {
            let element = pack_element(annotation)?;
            Some(sequences::pack_layout(
                function,
                pack.name().as_str(),
                element,
                types,
                graph,
                module,
                source,
            )?)
        } else if sequences::joined_pack(function, pack.name().as_str(), graph, module) {
            Some(sequences::pack_layout(
                function,
                pack.name().as_str(),
                Type::Str,
                types,
                graph,
                module,
                source,
            )?)
        } else {
            None
        };
        can_borrow_pack = method.is_none()
            && decorators.is_empty()
            && layout.is_some_and(|(_, borrowed)| borrowed);
        let ty = layout.map(|(ty, _)| ty);
        parameter_types.push(ty);
        declare(params.len(), module, pack.annotation(), None, None);
        params.push(Parameter {
            name: pack.name().to_string(),
            ty: ty.unwrap_or(Type::None),
            kind: ParameterKind::Variadic,
            default: None,
            sign_only: false,
        });
    }
    if let Some(keyword) = &function.parameters().last_kwarg() {
        let element = keyword.annotation().ok_or_else(|| {
            diagnostic_message(
                source,
                &*keyword,
                "keyword rest parameters need an element annotation",
            )
        })?;
        let mut element = pack_element(element)?;
        if method.is_none()
            && element == Type::ObjectValue
            && let Some((payload, nullable)) = graph.keyword_bounds.element(module, *keyword)
        {
            element = if nullable {
                types.optional(payload)
            } else {
                payload
            };
        }
        let ty = types.dict(Type::Str, element);
        declare(params.len(), module, keyword.annotation(), None, None);
        params.push(Parameter {
            name: keyword.name().to_string(),
            ty,
            kind: ParameterKind::KeywordRest,
            default: None,
            sign_only: false,
        });
        parameter_types.push(Some(ty));
    }
    // A .pyi describes the linked C function. Its ellipsis is not an executable body.
    let inert = graph.modules[module].archive.is_none()
        && annotations::inert_body(function)
        && !function
            .returns()
            .is_some_and(|value| graph.session.bottom_return_annotation(module, value));
    if inert && let Some(annotation) = function.returns() {
        graph.checked_inert_return(module, annotation.range());
        if let ast::ExprKind::Name(name) = annotation.classify() {
            graph.deferred_names(module, name.range());
        }
    }
    let document_return = function
        .returns()
        .and_then(|value| documents::annotation(graph, module, value));
    let returns = function
        .returns()
        .filter(|_| !inert && !generics.output())
        .filter(|value| {
            graph.resolve(module, *value) != Some(Binding::Intrinsic(Intrinsic::ArgparseNamespace))
                && namedtuples::annotation(graph, module, *value, types).is_none()
        })
        .map(|value| {
            // The failure path needs no result storage. Never mark a call
            // terminating from the annotation alone. Check the lowered body
            // and retain the ordinary proof of non-returning direct calls.
            if nonreturning_annotation(graph, module, value)
                && graph.modules[module].archive.is_none()
                && !imre_ast::code_flags::is_generator(function.body())
            {
                Ok(Type::None)
            } else if let ast::ExprKind::Subscript(subscript) = value.classify()
                && graph.resolve_type(module, subscript.value())
                    == Some(Binding::Intrinsic(Intrinsic::Declaration(
                        "typing.TypeGuard",
                    )))
                && function.parameters().iter_positionals().count()
                    > usize::from(receiver.is_some())
                && !imre_ast::code_flags::is_generator(function.body())
            {
                // A source guard must return an ordinary bool. Its assertion
                // alone never proves the runtime representation of an argument.
                annotation_in_class(subscript.slice(), graph, module, classes, types, owner)
                    .map(|_| Type::Bool)
            } else if let ast::ExprKind::Subscript(subscript) = value.classify()
                && graph.resolve_type(module, subscript.value())
                    == Some(Binding::Intrinsic(Intrinsic::Iterator))
                && !imre_ast::code_flags::is_generator(method.map_or(function.body(), |context| {
                    classes.definitions[context.class].methods[context.index]
                        .node()
                        .body()
                }))
            {
                // An ordinary function must return a live iterator, not an
                // iterable container. IO[Any] preserves the exact file
                // object and its text/binary tag across the call.
                if graph.resolve_type(module, subscript.slice())
                    == Some(Binding::Intrinsic(Intrinsic::Declaration("typing.AnyStr")))
                {
                    Ok(types.io_union())
                } else {
                    annotation_in_class(subscript.slice(), graph, module, classes, types, owner)
                        .map(|element| types.cursor(element))
                }
            } else if let ast::ExprKind::Subscript(subscript) = value.classify()
                && annotations::sequence_annotation(graph.resolve_type(module, subscript.value()))
            {
                annotation_in_class(subscript.slice(), graph, module, classes, types, owner).map(
                    |element| {
                        let list = types.list(element);
                        if types.text_enum_values(element) {
                            types.sequence_union(list)
                        } else {
                            list
                        }
                    },
                )
            } else if document_return == Some(documents::ANY) {
                Ok(Type::ObjectValue)
            } else if let Some(arms) =
                import_errors::available_return_arms(graph, module, function, value)
            {
                let members = arms
                    .into_iter()
                    .map(|arm| annotation_in_class(arm, graph, module, classes, types, owner))
                    .collect::<StdResult<Vec<_>, _>>()?;
                if let [only] = members.as_slice() {
                    Ok(*only)
                } else {
                    annotation_union(types, classes, members).ok_or_else(|| {
                        Report::at(
                            &graph.modules[module].source,
                            &value,
                            "return alternatives have no native representation",
                        )
                    })
                }
            } else {
                annotation_in_class(value, graph, module, classes, types, owner)
            }
        })
        .transpose()?
        .or(inert.then_some(Type::None))
        .or_else(|| match (receiver, function.name().as_str()) {
            (Some(_), "__init__" | "__post_init__") => Some(Type::None),
            (Some(_), "__str__" | "__repr__") => Some(Type::Str),
            (Some(_), "__bool__") => Some(Type::Bool),
            _ => None,
        });
    let returns = returns
        .or_else(|| {
            let Type::Class(owner) = receiver? else {
                return None;
            };
            recursive_records::method_result(function, class_info, owner)
        })
        .or_else(|| recursive_records::conditional_constructor(function, graph, module, classes))
        .or_else(|| {
            (receiver.is_none() && recursive_records::integer_fold(function, graph, module))
                .then_some(Type::Int)
        });
    let returns = if returns == Some(Type::TextIO)
        && method.is_none()
        && !function.is_async()
        && function.decorator_list().is_empty()
        && graph.modules[module].archive.is_none()
    {
        text_wrapper::factory_result(function, graph, module, classes).or(returns)
    } else {
        returns
    };
    let id = inference.register(parameter_types, returns, none_defaults);
    if generics.has_inputs() {
        inference.generics.borrow_mut().insert(id, generics);
    }
    let document_return = if inert {
        None
    } else if returns == Some(Type::JsonObject) {
        Some(documents::MAP)
    } else {
        document_return
    };
    inference.sequence_parameters(id, sequence_parameters);
    inference.document_annotations(id, document_parameters, document_return);
    if !inert && graph.modules[module].archive.is_none() {
        inference.discover_displays(graph, module, Some(function));
    }
    Ok(Signature {
        id,
        plain_source_signature: false,
        keyword_entry: function
            .parameters()
            .last_kwarg()
            .filter(|_| method.is_none())
            .and_then(|p| graph.keyword_bounds.entry(module, p)),
        can_borrow_pack,
        asynchronous: function.is_async(),
        parameter_declarations: parameter_declarations.into(),
        params,
        returns: returns.unwrap_or(Type::None),
        method,
    })
}

/// Every repeated path crosses a back-edge target. The targets, their
/// descendants, and code reachable from a runtime callback can run at
/// arbitrary depth. Callers in the acyclic prefix contribute one frame
/// each but cannot themselves fail entry. Preserve that prefix count
/// wherever an erased call can enter a display hook. Without such hooks,
/// siblings off the recursive paths can omit their frames altogether.
fn recursion_frames(
    graph: &[HashSet<usize>],
    entries: &HashSet<usize>,
    hooks: impl Iterator<Item = usize>,
) -> Vec<Option<ir::SourceFrame>> {
    use ir::SourceFrame::{Bounded, Depth};

    let mut pending: Vec<_> = hooks.collect();
    let mut required = vec![None; graph.len()];
    if pending.is_empty() {
        let mut callers = vec![Vec::new(); graph.len()];
        for (caller, callees) in graph.iter().enumerate() {
            for &callee in callees {
                callers[callee].push(caller);
            }
        }
        pending.extend(entries);
        while let Some(id) = pending.pop() {
            if required[id].is_none() {
                required[id] = Some(Bounded);
                pending.extend(&callers[id]);
            }
        }
    } else {
        required.fill(Some(Bounded));
    }
    // Traverse downward from the roots only. Starting from their callers
    // would give unrelated siblings the same depth as the recursive path.
    pending.extend(entries);
    while let Some(id) = pending.pop() {
        if !matches!(required[id], Some(Depth)) {
            required[id] = Some(Depth);
            pending.extend(&graph[id]);
        }
    }
    required
}

fn recursive_call_entries(graph: &[HashSet<usize>]) -> HashSet<usize> {
    let mut entries = HashSet::new();
    let mut states = vec![0; graph.len()];
    let mut pending = Vec::new();
    for root in 0..graph.len() {
        if states[root] != 0 {
            continue;
        }
        pending.push((root, false));
        while let Some((id, leaving)) = pending.pop() {
            if leaving {
                states[id] = 2;
                continue;
            }
            match states[id] {
                0 => {
                    states[id] = 1;
                    pending.push((id, true));
                    let start = pending.len();
                    pending.extend(graph[id].iter().map(|&callee| (callee, false)));
                    // Emission must choose the same entries regardless of hash iteration order.
                    pending[start..].sort_unstable();
                }
                // Every cycle crosses a back edge to an active ancestor.
                1 => {
                    entries.insert(id);
                }
                _ => {}
            }
        }
    }
    entries
}

fn error(source: &phase::Source, node: &impl Ranged, message: &str) -> Failure {
    Report::at(source, node, message).into()
}

fn unsupported_module_member(module: &str, member: &str) -> String {
    format!("unsupported module member `{module}.{member}`")
}

pub(crate) fn diagnostic_message(source: &str, node: &impl Ranged, message: &str) -> String {
    Report::unnamed(source, node, message).to_string()
}

/// Lower a fixed callable after resolving the annotation in its defining scope.
pub(crate) fn callable_annotation<E>(
    types: &Types,
    slice: ast::Expr<'_>,
    nested: impl Fn(ast::Expr<'_>) -> StdResult<Type, E>,
    invalid: impl Fn(&'static str) -> E,
) -> StdResult<Type, E> {
    let ast::ExprKind::Tuple(arguments) = slice.classify() else {
        return Err(invalid(
            "Callable requires an exact parameter list and return type",
        ));
    };
    if let Some((ast::ExprKind::EllipsisLiteral(_), returns)) = arguments
        .elts()
        .as_array()
        .map(|[node0, node1]| (node0.classify(), node1))
        && matches!(nested(returns)?, Type::ObjectValue | documents::ANY)
    {
        return Ok(Type::FunctionValue);
    }
    let Some((ast::ExprKind::List(parameters), returns)) = arguments
        .elts()
        .as_array()
        .map(|[node0, node1]| (node0.classify(), node1))
    else {
        return Err(invalid(
            "Callable requires an exact parameter list or Callable[..., Any]",
        ));
    };
    let parameters = parameters
        .elts()
        .iter()
        .map(&nested)
        .collect::<StdResult<Vec<_>, _>>()?;
    Ok(types.callable(parameters, nested(returns)?))
}

/// Lower all union arms together; an intermediate pair can lack a fixed layout.
/// Expand a PEP 604 annotation once, preserving spelling order and
/// avoiding recursion on a long left-associated expression.
pub(crate) fn union_arms(union: ast::ExprBinOp<'_>) -> impl Iterator<Item = ast::Expr<'_>> {
    let mut pending = vec![union.right(), union.left()];
    std::iter::from_fn(move || {
        while let Some(arm) = pending.pop() {
            if let ast::ExprKind::BinOp(part) = arm.classify()
                && part.op() == ast::Operator::BitOr
            {
                pending.extend([part.right(), part.left()]);
            } else {
                return Some(arm);
            }
        }
        None
    })
}

fn annotation(
    expression: ast::Expr<'_>,
    graph: &SourceGraph,
    module: ModuleId,
    classes: &Classes,
    types: &Types,
) -> StdResult<Type, Report> {
    // Keep the primary span so an initializer adding module context can
    // recognize an already named file, including an imported type alias.
    annotation_in_class(expression, graph, module, classes, types, None)
}

fn annotation_in_class(
    expression: ast::Expr<'_>,
    graph: &SourceGraph,
    module: ModuleId,
    classes: &Classes,
    types: &Types,
    owner: Option<usize>,
) -> StdResult<Type, Report> {
    annotation_at(
        expression,
        graph,
        module,
        classes,
        types,
        &graph.modules[module].source,
        owner,
    )
}

/// Quoted annotations are parsed as types, never executed. Keeping their source
/// separate preserves valid ranges even when the outer literal contains escapes.
fn annotation_at(
    expression: ast::Expr<'_>,
    graph: &SourceGraph,
    module: ModuleId,
    classes: &Classes,
    types: &Types,
    source: &str,
    owner: Option<usize>,
) -> StdResult<Type, Report> {
    annotation_with_aliases(
        expression,
        graph,
        (module, source),
        classes,
        types,
        owner,
        0,
    )
}

/// Return the checked layout of an annotation naming this physical declaration.
fn declaration_annotation(
    definition: DefinitionId,
    graph: &SourceGraph,
    classes: &Classes,
    types: &Types,
) -> Option<Type> {
    // The integer-fd selector keeps its immutable key in both the mapping
    // and the ready list. Its data field uses ObjectValue.
    let owner = &graph.modules[definition.module];
    if owner.is_bundled("selectors")
        && types
            .namedtuple(definition)
            .is_some_and(|ty| ty.name == "SelectorKey")
    {
        return Some(types.namedtuple_layout(
            crate::types::TupleOrigin::Declaration(definition),
            vec![Type::Int, Type::Int, Type::Int, Type::ObjectValue],
        ));
    }
    if owner.is_bundled("pkgutil")
        && types
            .namedtuple(definition)
            .is_some_and(|ty| ty.name == "ModuleInfo")
        && let Some(Binding::Definition(finder)) = owner.bindings.get("FileFinder")
        && let Some(&id) = classes.ids.get(finder)
    {
        return Some(types.namedtuple_layout(
            crate::types::TupleOrigin::Declaration(definition),
            vec![classes.instance(id), Type::Str, Type::Bool],
        ));
    }
    if classes.exceptions.contains_key(&definition) {
        return Some(
            classes
                .ids
                .get(&definition)
                .copied()
                .map_or(Type::Exception, Type::NamedException),
        );
    }

    classes.ids.get(&definition).map(|&id| classes.instance(id))
}

pub(crate) fn builtin_annotation(name: &str) -> Option<Type> {
    match name {
        "int" => Some(Type::Int),
        "range" => Some(Type::Range),
        "type" => Some(Type::BuiltinClass),
        "float" => Some(Type::Float),
        "bool" => Some(Type::Bool),
        "str" => Some(Type::Str),
        "bytes" => Some(Type::Bytes),
        "memoryview" => Some(Type::ByteView(None)),
        "bytearray" => Some(Type::ByteArray),
        "BaseException" | "Exception" => Some(Type::Exception),
        "ImportError" => Some(Type::ImportException),
        "object" => Some(Type::ObjectValue),
        _ => None,
    }
}

fn record_constructor_type(
    base: usize,
    expression: ast::Expr<'_>,
    graph: &SourceGraph,
    source: &str,
    classes: &Classes,
    types: &Types,
    alias_depth: usize,
) -> StdResult<Type, Report> {
    let class = &classes.definitions[base];
    let index = class.initializer.ok_or_else(|| {
        Report::unnamed(
            source,
            &expression,
            "type[T] requires a declared initializer",
        )
    })?;
    let params = &class.methods[index].node().parameters();
    if params.first_vararg().is_some() {
        return Err(Report::unnamed(
            source,
            &expression,
            "class factories require a fixed positional parameter list",
        ));
    }
    let origin = class.method_origins[index].module;
    let mut args = params
        .iter_non_variadic()
        .skip(1)
        .map(|p| {
            let annotation = p.annotation().ok_or_else(|| {
                Report::unnamed(
                    source,
                    &expression,
                    "class factory parameters require exact annotations",
                )
            })?;
            annotation_with_aliases(
                annotation,
                graph,
                (origin, &graph.modules[origin].source),
                classes,
                types,
                Some(base),
                alias_depth + 1,
            )
        })
        .collect::<StdResult<Vec<_>, _>>()?;
    if let Some(pack) = &params.last_kwarg() {
        let annotation = pack.annotation().ok_or_else(|| {
            Report::unnamed(
                source,
                &expression,
                "class factory keyword packs need an annotation",
            )
        })?;
        let item = annotation_with_aliases(
            annotation,
            graph,
            (origin, &graph.modules[origin].source),
            classes,
            types,
            Some(base),
            alias_depth + 1,
        )?;
        args.push(types.dict(Type::Str, item));
    }
    Ok(types.record_constructor(base, args))
}

fn collection_layout(types: &Types, item: Type) -> bool {
    matches!(
        item,
        Type::Str | Type::Bytes | Type::Int | Type::Bool | Type::Class(_) | Type::Enum(_)
    ) || types.is_plain_tuple(item)
        || types.text_enum_values(item)
        || types.exact_record_union(item).is_some()
}

/// A nominal base already represents every concrete subclass. Remove
/// redundant direct arms before asking for disjoint runtime tags. Keep
/// None and unrelated arms, and leave value inference unchanged.
fn annotation_union(types: &Types, classes: &Classes, mut members: Vec<Type>) -> Option<Type> {
    // A class and a function can meet at a positional factory interface.
    // Check the concrete constructor when a value enters that interface,
    // since a subclass may have different parameters from its parent.
    // First normalize a single compatible calling convention even
    // when other arms (including None) surround the factory pair.
    // Distinct candidate signatures must never be selected by order.
    if members
        .iter()
        .any(|&ty| types.constructor_base(ty).is_some())
    {
        let mut candidates = HashMap::new();
        for &callback in &members {
            if let Some((params, result @ Type::Class(base))) = types.signature(callback)
                && types.callable(params, result) == callback
            {
                candidates
                    .entry(base)
                    .and_modify(|entry: &mut Option<Type>| {
                        if *entry != Some(callback) {
                            *entry = None;
                        }
                    })
                    .or_insert(Some(callback));
            }
        }
        members.retain(|&factory| {
            types
                .constructor_base(factory)
                .is_none_or(|base| !matches!(candidates.get(&base), Some(Some(_))))
        });
    }
    let bases: HashSet<_> = members
        .iter()
        .filter_map(|ty| match ty {
            Type::Class(id) => Some(*id),
            _ => None,
        })
        .collect();
    if bases.len() > 1 {
        members.retain(|ty| {
            !matches!(ty, Type::Class(id) if classes.definitions[*id].bases.iter().any(|base| bases.contains(base)))
        });
    }
    types.declared_union(&members)
}

fn annotation_with_aliases(
    expression: ast::Expr<'_>,
    graph: &SourceGraph,
    (module, source): (ModuleId, &str),
    classes: &Classes,
    types: &Types,
    owner: Option<usize>,
    alias_depth: usize,
) -> StdResult<Type, Report> {
    let invalid_at = |site: ast::Expr<'_>, message: &str| {
        // Factory signatures and aliases can refer to declarations in a
        // different module. Quoted annotations use an independent buffer.
        let origin = &graph.modules[module].source;
        // A direct annotation needs the original path too. Signature probes
        // can propagate the report before a caller supplies module context.
        if std::ptr::eq(source, &**origin) {
            Report::at(origin, &site, message)
        } else {
            Report::unnamed(source, &site, message)
        }
    };
    let invalid = |message: &str| invalid_at(expression, message);
    if alias_depth >= 32 {
        return Err(invalid(
            "type aliases nest more than 32 levels or form a cycle",
        ));
    }
    let binding = graph.resolve_type(module, expression);
    if let Some(Binding::Value(id)) = binding
        && let Some(ty) = graph.scalar_annotation(id).and_then(builtin_annotation)
    {
        return Ok(ty);
    }
    if let ast::ExprKind::Subscript(sub) = expression.classify()
        && let Some(arms) = graph.record_application(module, sub)
    {
        let mut records = Vec::with_capacity(arms.len());
        for arm in arms {
            let id = classes
                .ids
                .get(&arm.record)
                .copied()
                .ok_or_else(|| invalid("generic record needs a linked class layout"))?;
            match graph.record_argument_bound(classes, &arm) {
                Some(false) => {
                    return Err(invalid(
                        "generic argument does not match its declared bound",
                    ));
                }
                Some(true) => {}
                None => {
                    let storage = types
                        .record_argument(arm.record, arm.parameter)
                        .ok_or_else(|| invalid("generic record needs a closed parameter layout"))?;
                    let actual = annotation_with_aliases(
                        arm.argument,
                        graph,
                        (arm.module, &graph.modules[arm.module].source),
                        classes,
                        types,
                        None,
                        alias_depth + 1,
                    )?;
                    let base = types.payload(storage).unwrap_or(storage);
                    if actual != storage
                        && actual != base
                        && !(actual == Type::None && base != storage)
                        && !types
                            .members(base)
                            .is_some_and(|members| members.contains(&actual))
                    {
                        return Err(invalid(
                            "generic argument is outside its checked record layout",
                        ));
                    }
                }
            }
            records.push(classes.instance(id));
        }
        return annotation_union(types, classes, records)
            .ok_or_else(|| invalid("generic union requires distinguishable record layouts"));
    }
    if let Some(Binding::TypeAlias(origin, index)) = binding {
        let module = &graph.modules[origin];
        if let Some(value) = module.aliases[index].annotation_value(module) {
            if let ast::ExprKind::Subscript(list) = value.classify()
                && (matches!(list.value().classify(), ast::ExprKind::Name(name) if name.id() == "list")
                    || graph.resolve_type(origin, list.value())
                        == Some(Binding::Intrinsic(Intrinsic::Named("typing.List"))))
                && graph.resolve_type(origin, list.slice())
                    != Some(Binding::Intrinsic(Intrinsic::Any))
            {
                return types
                    .list_alias((origin, index), || {
                        annotation_with_aliases(
                            list.slice(),
                            graph,
                            (origin, &module.source),
                            classes,
                            types,
                            owner,
                            alias_depth + 1,
                        )
                    })?
                    .ok_or_else(|| {
                        invalid("recursive list aliases require fixed tuple back references")
                    });
            }
            let declared = annotation_with_aliases(
                value,
                graph,
                (origin, &module.source),
                classes,
                types,
                owner,
                alias_depth + 1,
            )?;
            return Ok(typing::alias_layout(graph, (origin, index), declared));
        }
    }
    if let ast::ExprKind::StringLiteral(value) = expression.classify() {
        check_string(value, source)?;
    }
    if let Some(class) = graph.session.annotation_class(module, expression) {
        let (origin, name) = match class {
            crate::analysis::AnnotationClass::Builtin(layout) => {
                return layout.ok_or_else(|| invalid("unsupported exact type annotation"));
            }
            crate::analysis::AnnotationClass::Linked(origin, name) => (origin, name),
            crate::analysis::AnnotationClass::Declaration { location, .. } => {
                return Err(invalid(&format!(
                    "class declared at {location} has no linked native layout"
                ))
                .classified(Kind::UnlinkedClass));
            }
        };
        let body = &graph.modules[origin].parsed.syntax().body();
        let statement = body.partition_point(|stmt| stmt.end() <= name.start());
        if body
            .get(statement)
            .and_then(ast::Stmt::as_class_def_stmt)
            .is_some_and(|class| class.name().range() == name)
            && let Some(ty) = declaration_annotation(
                DefinitionId {
                    module: origin,
                    statement,
                },
                graph,
                classes,
                types,
            )
        {
            return Ok(ty);
        }
    }
    if let ast::ExprKind::StringLiteral(value) = expression.classify() {
        let contents = value.value().to_str();
        let parsed = ruff_python_parser::parse_expression(contents)
            .map_err(|_| invalid("invalid quoted type annotation"))?;
        return annotation_with_aliases(
            parsed.expr(),
            graph,
            (module, contents),
            classes,
            types,
            owner,
            alias_depth,
        )
        .map_err(|message| message.in_quoted_annotation(invalid));
    }
    if let Some(ty) = annotations::fixed_instance_type(binding) {
        return Ok(ty);
    }
    match binding {
        // A fixed slot can retain any of the existing supported native
        // owners. Stores still pass through object_value_supported, and
        // operations on the value require their usual checked projections.
        Some(Binding::Intrinsic(Intrinsic::Any)) => return Ok(Type::ObjectValue),
        Some(parameter @ (Binding::Value(_) | Binding::ConditionalValue)) => {
            if owner.is_none()
                && let Some(bound) = graph.function_parameter_bound(module, expression)
            {
                use crate::modules::FunctionBound;
                let class = match bound {
                    FunctionBound::Function => return Ok(Type::FunctionValue),
                    FunctionBound::Class(id) | FunctionBound::ClassOrFunction(id) => id,
                };
                if let Some(&id) = classes.ids.get(&class)
                    && let ty @ Type::Class(_) = classes.instance(id)
                {
                    if matches!(bound, FunctionBound::ClassOrFunction(_)) {
                        return types
                            .declared_union(&[ty, Type::FunctionValue])
                            .ok_or_else(|| invalid("unsupported callable and class bound"));
                    }
                    return Ok(ty);
                }
            }
            if let Some(class) = owner
                && let Some(ty) = std::iter::once(&class)
                    .chain(&classes.definitions[class].bases)
                    .find_map(|&id| {
                        graph.class_parameter_type(
                            module,
                            classes.definitions[id].definition,
                            expression,
                            parameter,
                            types,
                            |origin, bound| {
                                annotation_with_aliases(
                                    bound,
                                    graph,
                                    (origin, &graph.modules[origin].source),
                                    classes,
                                    types,
                                    None,
                                    alias_depth + 1,
                                )
                                .ok()
                            },
                        )
                    })
            {
                return Ok(ty);
            }
            if let Some(class) = owner
                && let Binding::Value(variable) = parameter
                && std::iter::once(&class)
                    .chain(&classes.definitions[class].bases)
                    .any(|&id| {
                        graph
                            .receiver_parameter(
                                module,
                                classes.definitions[id].definition,
                                expression,
                                variable,
                            )
                            .is_some()
                    })
            {
                return Ok(classes.instance(class));
            }
            if let Some(class) = owner
                && let Binding::Value(variable) = parameter
                && graph
                    .erased_callback_result(
                        module,
                        classes.definitions[class].definition,
                        expression,
                        variable,
                    )
                    .is_some()
            {
                return Ok(Type::ObjectValue);
            }
        }
        Some(Binding::Definition(definition)) => {
            if let Some(class) = graph.dictionary_declaration(definition) {
                return typed_dictionaries::annotation(
                    graph,
                    definition.module,
                    class,
                    classes,
                    types,
                    alias_depth,
                );
            }
            if let Some(ty) = declaration_annotation(definition, graph, classes, types) {
                return Ok(ty);
            }
        }

        Some(Binding::Intrinsic(Intrinsic::SelfType)) => {
            return owner
                .map(|id| classes.instance(id))
                .ok_or_else(|| invalid("Self is supported only inside a fixed class"));
        }
        Some(Binding::Intrinsic(Intrinsic::Readiness(ir::Readiness::New))) => {
            return Ok(Type::Poll);
        }
        Some(Binding::Intrinsic(Intrinsic::ARRAY)) => return Ok(Type::FloatArray(None)),
        Some(Binding::Intrinsic(Intrinsic::Deque)) => return Ok(types.deque(Type::Int)),
        Some(Binding::Intrinsic(Intrinsic::Counter)) => return Ok(types.counter(Type::Str)),
        Some(Binding::Intrinsic(Intrinsic::ChainMap)) => {
            return Ok(types.chainmap(Type::Str, Type::Int));
        }
        Some(Binding::Intrinsic(Intrinsic::RegexPattern)) => {
            return Ok(types
                .declared_union(&[Type::RegexPattern, Type::RegexBytesPattern])
                .unwrap());
        }
        Some(Binding::Intrinsic(Intrinsic::RegexMatch)) => {
            return Ok(types
                .declared_union(&[Type::RegexMatch, Type::RegexBytesMatch])
                .unwrap());
        }
        Some(Binding::Intrinsic(Intrinsic::Declaration("typing.AnyStr"))) => {
            return Ok(types.declared_union(&[Type::Str, Type::Bytes]).unwrap());
        }
        Some(Binding::Intrinsic(Intrinsic::TextIO)) => return Ok(Type::TextIO),
        Some(Binding::Intrinsic(Intrinsic::BinaryIO)) => return Ok(Type::BinaryIO),
        Some(Binding::Intrinsic(Intrinsic::JsonDecoderClass)) => return Ok(Type::JsonDecoder),
        Some(Binding::Intrinsic(Intrinsic::JsonEncoderClass)) => return Ok(Type::JsonEncoder),
        Some(Binding::Intrinsic(Intrinsic::Socket)) => return Ok(Type::Socket),
        Some(Binding::Intrinsic(Intrinsic::ZipFile)) => return Ok(Type::ZipFile),
        Some(Binding::Intrinsic(Intrinsic::ThreadClass)) => return Ok(Type::Thread),
        Some(Binding::Intrinsic(Intrinsic::ThreadPoolClass)) => return Ok(Type::ThreadPool),
        Some(Binding::Intrinsic(Intrinsic::ThreadLockClass { .. })) => return Ok(Type::ThreadLock),
        Some(Binding::Intrinsic(Intrinsic::TensorClass)) => return Ok(Type::Tensor),
        Some(Binding::Intrinsic(Intrinsic::ZipInfo)) => return Ok(Type::ZipInfo),
        Some(Binding::Intrinsic(Intrinsic::ContextVar)) => {
            return Ok(types.context_var(Type::ObjectValue));
        }
        Some(Binding::Intrinsic(Intrinsic::LogFormatter)) => return Ok(Type::LogFormatter),
        Some(Binding::Intrinsic(Intrinsic::HandlerLevelType)) => return Ok(types.string_or_int()),
        Some(Binding::Intrinsic(Intrinsic::TextOutputType)) => return Ok(Type::TextOutput),
        Some(Binding::Intrinsic(Intrinsic::HandlerLock)) => return Ok(Type::HandlerLock),
        Some(Binding::Intrinsic(Intrinsic::Logger)) => return Ok(Type::Logger),
        Some(Binding::Intrinsic(Intrinsic::LogManager)) => return Ok(Type::LogManager),
        Some(Binding::Intrinsic(Intrinsic::TimedFileHandler)) => return Ok(Type::TimedFileHandler),
        Some(Binding::Intrinsic(Intrinsic::Calendar(kind))) => return Ok(Type::Calendar(kind)),
        Some(Binding::Intrinsic(Intrinsic::ModuleType)) => return Ok(Type::NativeModule),
        Some(Binding::Intrinsic(Intrinsic::PatchSet)) => {
            return Ok(Type::Patch(ir::PatchKind::Set));
        }
        Some(Binding::Intrinsic(Intrinsic::PatchedFile)) => {
            return Ok(Type::Patch(ir::PatchKind::File));
        }
        Some(Binding::Intrinsic(Intrinsic::Hunk)) => return Ok(Type::Patch(ir::PatchKind::Hunk)),
        Some(Binding::Intrinsic(Intrinsic::StructTime)) => return Ok(types.struct_time()),
        Some(Binding::Intrinsic(Intrinsic::StatResult)) => return Ok(types.stat_result()),
        Some(Binding::Intrinsic(Intrinsic::SplitResult { bytes })) => {
            return Ok(types.url_split_result(bytes));
        }
        Some(Binding::Intrinsic(Intrinsic::Named(
            name @ ("urllib.parse.DefragResult" | "urllib.parse.DefragResultBytes"),
        ))) => {
            return Err(invalid(&format!(
                "{name} has no native annotation layout. Store the URL and fragment as separate values"
            )));
        }
        Some(Binding::Intrinsic(Intrinsic::PurePath(flavor))) => return Ok(Type::PurePath(flavor)),
        Some(Binding::Intrinsic(Intrinsic::CompletedProcess)) => {
            return Ok(Type::CompletedProcess(
                crate::ir::ProcessCapture::TEXT,
                None,
            ));
        }
        _ => {}
    }
    let nested = |expression: ast::Expr<'_>| {
        annotation_with_aliases(
            expression,
            graph,
            (module, source),
            classes,
            types,
            owner,
            alias_depth,
        )
    };
    // A type-only import does not execute at module initialization. When
    // the payload ABI of an optional function depends on such a declaration,
    // specialize the storage to its absent arm. Every argument, return and
    // later store is still checked against None. Supplying an actual function
    // requires its linked signature and must fail until it is available.
    let nullable_callback = |candidate: ast::Expr<'_>| {
        let ast::ExprKind::Subscript(sub) = candidate.classify() else {
            return None;
        };
        if !graph.reachable_only()
            || graph.resolve_type(module, sub.value())
                != Some(Binding::Intrinsic(Intrinsic::Callable))
            || !matches!(sub.slice().classify(), ast::ExprKind::Tuple(args)
                if matches!(args.elts().as_array().map(|[node0,node1]| (node0.classify(),node1,)), Some((ast::ExprKind::List(_),_,))))
        {
            return None;
        }
        Some(match nested(candidate) {
            Err(report) if report.kind == Kind::UnlinkedClass => Ok(Type::None),
            other => other.map(|ty| types.optional(ty)),
        })
    };
    match expression.classify() {
        ast::ExprKind::Name(name) => builtin_annotation(name.id())
            .ok_or_else(|| invalid("unsupported exact type annotation")),
        ast::ExprKind::NoneLiteral(_) => Ok(Type::None),

        ast::ExprKind::Subscript(value)
            if matches!(value.value().classify(), ast::ExprKind::Name(name) if name.id() == "type")
                && graph.resolve_type(module, value.value()).is_none() =>
        {
            let target = nested(value.slice())?;
            if target == Type::Exception
                && graph.reads_builtin(module, value.value(), "type")
                && graph.reads_builtin(module, value.slice(), "BaseException")
            {
                return Ok(Type::ExceptionClass);
            }
            // An unconstrained type parameter or Any describes a class
            // object. Store its identity like bare type. This grants no
            // unchecked constructor signature to a call through the field.
            if target == Type::ObjectValue
                && matches!(
                    graph.resolve_type(module, value.slice()),
                    Some(
                        Binding::Intrinsic(Intrinsic::Any)
                            | Binding::Value(_)
                            | Binding::ConditionalValue
                    )
                )
            {
                return Ok(Type::BuiltinClass);
            }
            let Type::Class(base) = target else {
                return Err(invalid("type[T] requires a fixed record class"));
            };
            record_constructor_type(base, expression, graph, source, classes, types, alias_depth)
        }
        ast::ExprKind::Subscript(_)
            if let Some(parameter) = annotations::path_parameter(graph, module, expression) =>
        {
            match nested(parameter)? {
                Type::Str => Ok(annotations::path_record(graph, classes, "str")
                    .and_then(|record| types.union(&[Type::Path, record]))
                    .unwrap_or(Type::Path)),
                Type::Bytes => annotations::path_record(graph, classes, "bytes").ok_or_else(|| {
                    invalid("PathLike[bytes] needs a unique concrete bytes path implementation")
                }),
                _ => Err(invalid(
                    "a native PathLike annotation requires str or bytes",
                )),
            }
        }
        ast::ExprKind::Subscript(subscript)
            if graph.resolve_type(module, subscript.value())
                == Some(Binding::Intrinsic(Intrinsic::NominalClass(
                    "collections.abc.MutableMapping",
                ))) =>
        {
            // A writable interface must preserve mutations and owner identity.
            // Only an invariant dictionary layout can satisfy this contract.
            let ast::ExprKind::Tuple(pair) = subscript.slice().classify() else {
                return Err(invalid("MutableMapping requires a key and value type"));
            };
            let Some([key, value]) = pair.elts().as_array() else {
                return Err(invalid("MutableMapping requires a key and value type"));
            };
            let key = nested(key)?;
            if !types.table_key(key) {
                return Err(invalid(
                    "MutableMapping needs a supported immutable key type",
                ));
            }
            Ok(types.dict(key, nested(value)?))
        }
        ast::ExprKind::Subscript(subscript)
            if matches!(
                graph.resolve_type(module, subscript.value()),
                Some(Binding::Intrinsic(
                    Intrinsic::Mapping | Intrinsic::TYPING_MAPPING
                ))
            ) =>
        {
            if let ast::ExprKind::Tuple(pair) = subscript.slice().classify()
                && let Some([key, value]) = pair.elts().as_array()
                && let key = nested(key)?
                && matches!(
                    key,
                    Type::Str | Type::Int | Type::Bytes | Type::Enum(_) | Type::ObjectValue
                )
            {
                let field = nested(value)?;
                if matches!(
                    field,
                    Type::Class(_)
                        | Type::Bool
                        | Type::Int
                        | Type::Str
                        | Type::Bytes
                        | Type::ObjectValue
                ) || (key != Type::ObjectValue && types.is_synchronous_callback(field))
                {
                    return Ok(types.read_only_mapping(key, field));
                }
            }
            Err(invalid("Mapping needs supported key and value layouts"))
        }
        ast::ExprKind::Subscript(subscript)
            if let Some(Binding::Intrinsic(
                kind @ (Intrinsic::ContextVar | Intrinsic::ContextToken),
            )) = graph.resolve_type(module, subscript.value()) =>
        {
            let Type::ContextVar(id) = types.context_var(nested(subscript.slice())?) else {
                unreachable!()
            };
            Ok(if kind == Intrinsic::ContextVar {
                Type::ContextVar(id)
            } else {
                Type::ContextToken(id)
            })
        }
        ast::ExprKind::Subscript(subscript)
            if graph.resolve_type(module, subscript.value())
                == Some(Binding::Intrinsic(Intrinsic::Literal)) =>
        {
            // An Enum member has its class's nominal tag representation.
            // Check existence without evaluating the annotation or creating
            // a second payload. No narrowing to a constant tag is assumed.
            if let ast::ExprKind::Attribute(member) = subscript.slice().classify()
                && let Some(Binding::Definition(def)) = graph.resolve_type(module, member.value())
                && let Some(&id) = classes.ids.get(&def)
                && let Some(values) = &classes.definitions[id].enum_members
                && values.names.contains_key(member.attr().as_str())
            {
                return Ok(classes.instance(id));
            }
            literals::annotation(subscript.slice(), types, source).map_err(Into::into)
        }
        ast::ExprKind::Subscript(value)
            if let Some(result) = graph.erased_generic_annotation(module, value, classes) =>
        {
            let id = result.map_err(invalid)?;
            let class = classes
                .ids
                .get(&id)
                .ok_or_else(|| invalid("generic annotation requires a linked native layout"))?;
            Ok(classes.instance(*class))
        }
        ast::ExprKind::Subscript(value)
            if annotations::collection_annotation(graph.resolve_type(module, value.value()))
                && let item = nested(value.slice())?
                && collection_layout(types, item) =>
        {
            // Preserve the concrete owner and item order. A different kind
            // of collection, such as a set or mapping, cannot coerce to
            // either member just because its items have the same type.
            Ok(types.collection(item))
        }
        ast::ExprKind::Subscript(value)
            if annotations::sequence_annotation(graph.resolve_type(module, value.value()))
                && let item = nested(value.slice())?
                && (matches!(item, Type::Int | Type::Str | Type::Class(_))
                    || types.is_plain_tuple(item)
                    || types.text_enum_values(item)) =>
        {
            // A nested read-only annotation has no call site on which to
            // specialize. Keep both owners and dispatch reads on their tag.
            // The item layout stays invariant even for mutable record lists.
            Ok(types.sequence_union(types.list(item)))
        }
        ast::ExprKind::Subscript(value)
            if graph.resolve_type(module, value.value())
                == Some(Binding::Intrinsic(Intrinsic::AbstractSet))
                && nested(value.slice())? == Type::Str =>
        {
            Ok(Type::StringKeys)
        }
        ast::ExprKind::Subscript(value)
            if let Some(Binding::Intrinsic(
                kind @ (Intrinsic::RegexPattern | Intrinsic::RegexMatch),
            )) = graph.resolve_type(module, value.value()) =>
        {
            match (kind, nested(value.slice())?) {
                (Intrinsic::RegexPattern, Type::Str) => Ok(Type::RegexPattern),
                (Intrinsic::RegexPattern, Type::Bytes) => Ok(Type::RegexBytesPattern),
                (Intrinsic::RegexMatch, Type::Str) => Ok(Type::RegexMatch),
                (Intrinsic::RegexMatch, Type::Bytes) => Ok(Type::RegexBytesMatch),
                _ => Err(invalid("regex annotations require str or bytes")),
            }
        }
        ast::ExprKind::Subscript(value)
            if graph.resolve_type(module, value.value())
                == Some(Binding::Intrinsic(Intrinsic::Awaitable)) =>
        {
            Ok(types.coroutine(nested(value.slice())?))
        }
        ast::ExprKind::Subscript(value)
            if matches!(
                graph.resolve_type(module, value.value()),
                Some(Binding::Intrinsic(Intrinsic::CompletedProcess))
            ) =>
        {
            let capture = match nested(value.slice())? {
                Type::Str => crate::ir::ProcessCapture::TEXT,
                Type::Bytes => crate::ir::ProcessCapture::BYTES,
                _ => {
                    return Err(invalid("CompletedProcess requires str or bytes output"));
                }
            };
            Ok(Type::CompletedProcess(capture, None))
        }
        ast::ExprKind::Subscript(value)
            if matches!(
                graph.resolve_type(module, value.value()),
                Some(Binding::Intrinsic(Intrinsic::Callable))
            ) =>
        {
            callable_annotation(
                types,
                value.slice(),
                |arg| {
                    if let ast::ExprKind::Subscript(sub) = arg.classify()
                        && graph.resolve_type(module, sub.value())
                            == Some(Binding::Intrinsic(Intrinsic::Iterator))
                    {
                        nested(sub.slice()).map(|item| types.cursor(item))
                    } else {
                        nested(arg)
                    }
                },
                invalid,
            )
        }
        ast::ExprKind::Subscript(value)
            if graph.resolve_type(module, value.value())
                == Some(Binding::Intrinsic(Intrinsic::Optional)) =>
        {
            if documents::annotation(graph, module, value.slice()) == Some(documents::ANY) {
                return Ok(Type::ObjectValue);
            }
            if let Some(result) = nullable_callback(value.slice()) {
                return result;
            }
            Ok(types.optional(nested(value.slice())?))
        }
        ast::ExprKind::Subscript(value)
            if matches!(
                graph.resolve_type(module, value.value()),
                Some(Binding::Intrinsic(Intrinsic::Union))
            ) =>
        {
            let members = if let ast::ExprKind::Tuple(arguments) = value.slice().classify() {
                if let Some(
                    [ast::ExprKind::NoneLiteral(_), other] | [other, ast::ExprKind::NoneLiteral(_)],
                ) = imre_ast::expr_pair(arguments.elts())
                    && let Some(result) = nullable_callback(other.view())
                {
                    return result;
                }
                arguments
                    .elts()
                    .iter()
                    .map(nested)
                    .collect::<StdResult<Vec<_>, _>>()?
            } else {
                vec![nested(value.slice())?]
            };
            annotation_union(types, classes, members).ok_or_else(|| {
                invalid("finite unions support str | bytes and nullable exact types")
            })
        }
        ast::ExprKind::Subscript(value) => match value.value().classify() {
            ast::ExprKind::Name(name)
                if name.id() == "memoryview"
                    && graph.resolve_type(module, value.value()).is_none() =>
            {
                match nested(value.slice())? {
                    Type::Float => Ok(Type::FloatView(None)),
                    Type::Int => Ok(Type::ByteView(None)),
                    _ => Err(invalid_at(
                        value.slice(),
                        "native memoryview elements must be float or int",
                    )),
                }
            }
            item if matches!(
                graph.resolve_type(module, item.view()),
                Some(Binding::Intrinsic(
                    Intrinsic::Iterable | Intrinsic::Iterator
                ))
            ) =>
            {
                let element = nested(value.slice())?;
                if owner.is_some_and(|id| classes.definitions[id].dataclass.is_some())
                    && element == Type::Str
                    && graph.resolve_type(module, item.view())
                        == Some(Binding::Intrinsic(Intrinsic::Iterable))
                {
                    Ok(Type::StringIterable)
                } else {
                    Ok(types.list(element))
                }
            }
            item if graph.resolve_type(module, item.view())
                == Some(Binding::Intrinsic(Intrinsic::TYPING_IO)) =>
            {
                match nested(value.slice())? {
                    Type::Str => Ok(Type::TextIO),
                    Type::Bytes => Ok(Type::BinaryIO),
                    Type::ObjectValue
                        if graph.resolve_type(module, value.slice())
                            == Some(Binding::Intrinsic(Intrinsic::Any)) =>
                    {
                        Ok(types.io_union())
                    }
                    _ => Err(invalid_at(
                        value.slice(),
                        "checked IO requires str, bytes or Any",
                    )),
                }
            }
            item if graph.resolve_type(module, item.view())
                == Some(Binding::Intrinsic(Intrinsic::ARRAY)) =>
            {
                if nested(value.slice())? != Type::Float {
                    return Err(invalid_at(
                        value.slice(),
                        "only array[float] has native storage",
                    ));
                }
                Ok(Type::FloatArray(None))
            }
            item if graph.resolve_type(module, item.view())
                == Some(Binding::Intrinsic(Intrinsic::Deque)) =>
            {
                Ok(types.deque(nested(value.slice())?))
            }
            item if graph.resolve_type(module, item.view())
                == Some(Binding::Intrinsic(Intrinsic::Counter)) =>
            {
                let key = nested(value.slice())?;
                if !types.table_key(key) {
                    return Err(invalid_at(
                        value.slice(),
                        "Counter requires an immutable key type",
                    ));
                }
                Ok(types.counter(key))
            }
            item if graph.resolve_type(module, item.view())
                == Some(Binding::Intrinsic(Intrinsic::Final)) =>
            {
                nested(value.slice())
            }
            receiver
                if matches!(receiver, ast::ExprKind::Name(name) if name.id() == "list")
                    || graph.resolve_type(module, receiver.view())
                        == Some(Binding::Intrinsic(Intrinsic::Named("typing.List"))) =>
            {
                let element = if graph.resolve_type(module, value.slice())
                    == Some(Binding::Intrinsic(Intrinsic::Any))
                {
                    Type::ObjectValue
                } else {
                    nested(value.slice())?
                };
                Ok(types.list(element))
            }
            ast::ExprKind::Name(name)
                if name.id() == "frozenset"
                    && graph.resolve_type(module, value.value()).is_none() =>
            {
                match nested(value.slice())? {
                    Type::Str => Ok(Type::FrozenStrings),
                    Type::Int => Ok(Type::FrozenInts),
                    _ => Err(invalid("frozenset elements must be str or int")),
                }
            }
            receiver
                if matches!(receiver, ast::ExprKind::Name(name) if name.id() == "set")
                    || graph.resolve_type(module, receiver.view())
                        == Some(Binding::Intrinsic(Intrinsic::Named("typing.Set"))) =>
            {
                let element = nested(value.slice())?;
                if !types.table_key(element) {
                    return Err(invalid_at(
                        value.slice(),
                        "set elements must be int, str, bytes, Path, or immutable scalar tuples",
                    ));
                }
                Ok(types.set(element))
            }
            receiver
                if matches!(receiver, ast::ExprKind::Name(name) if name.id() == "dict")
                    || matches!(
                        graph.resolve_type(module, receiver.view()),
                        Some(Binding::Intrinsic(
                            Intrinsic::Named("typing.Dict")
                                | Intrinsic::DefaultDict
                                | Intrinsic::ChainMap
                                | Intrinsic::OrderedDict
                        ))
                    ) =>
            {
                let ast::ExprKind::Tuple(arguments) = value.slice().classify() else {
                    return Err(invalid("dict requires key and value types"));
                };
                let Some([key, value]) = arguments.elts().as_array() else {
                    return Err(invalid("dict requires key and value types"));
                };
                let key_type = nested(key)?;
                if (matches!(receiver, ast::ExprKind::Name(name) if name.id() == "dict")
                    || graph.resolve_type(module, receiver.view())
                        == Some(Binding::Intrinsic(Intrinsic::Named("typing.Dict"))))
                    && key_type == Type::Str
                    && graph.resolve_type(module, value) == Some(Binding::Intrinsic(Intrinsic::Any))
                {
                    return Ok(Type::JsonObject);
                }
                if !types.table_key(key_type) {
                    return Err(invalid_at(
                        key,
                        "dictionary keys must be int, str, bytes, Path, or immutable scalar tuples",
                    ));
                }
                let value_type = nested(value)?;
                if graph.resolve_type(module, receiver.view())
                    == Some(Binding::Intrinsic(Intrinsic::ChainMap))
                {
                    return Ok(types.chainmap(key_type, value_type));
                }
                if graph.resolve_type(module, receiver.view())
                    == Some(Binding::Intrinsic(Intrinsic::DefaultDict))
                {
                    if types.element(value_type).is_none()
                        && types.var_tuple_element(value_type).is_none()
                    {
                        return Err(invalid_at(
                            value,
                            "defaultdict requires a typed list or variable tuple value",
                        ));
                    }
                    Ok(types.default_sequence_dict(key_type, value_type))
                } else if graph.resolve_type(module, receiver.view())
                    == Some(Binding::Intrinsic(Intrinsic::OrderedDict))
                {
                    Ok(types.ordered_dict(key_type, value_type))
                } else {
                    Ok(types.dict(key_type, value_type))
                }
            }
            receiver
                if matches!(receiver, ast::ExprKind::Name(name) if name.id() == "tuple")
                    || graph.resolve_type(module, receiver.view())
                        == Some(Binding::Intrinsic(Intrinsic::Named("typing.Tuple"))) =>
            {
                if let ast::ExprKind::Tuple(fields) = value.slice().classify()
                    && let Some((element, ast::ExprKind::EllipsisLiteral(_))) = fields
                        .elts()
                        .as_array()
                        .map(|[node0, node1]| (node0, node1.classify()))
                {
                    let element = nested(element)?;
                    return Ok(if element == Type::ExceptionClass {
                        Type::ExceptionClasses
                    } else {
                        types.var_tuple(element)
                    });
                }
                let fields = if let ast::ExprKind::Tuple(fields) = value.slice().classify() {
                    fields
                        .elts()
                        .iter()
                        .map(nested)
                        .collect::<StdResult<Vec<_>, _>>()?
                } else {
                    vec![nested(value.slice())?]
                };
                Ok(types.tuple(fields))
            }
            _ => Err(invalid(
                "only list[T], dict[K, V], set[T], and fixed tuple[T, ...] are supported",
            )),
        },
        ast::ExprKind::BinOp(union) if union.op() == ast::Operator::BitOr => {
            // The tagged owner already distinguishes None. An additional
            // nullable wrapper would introduce two representations of None.
            if let (ast::ExprKind::NoneLiteral(_), other) | (other, ast::ExprKind::NoneLiteral(_)) =
                (union.left().classify(), union.right().classify())
                && documents::annotation(graph, module, other.view()) == Some(documents::ANY)
            {
                return Ok(Type::ObjectValue);
            }
            if let (ast::ExprKind::NoneLiteral(_), other) | (other, ast::ExprKind::NoneLiteral(_)) =
                (union.left().classify(), union.right().classify())
                && let Some(result) = nullable_callback(other.view())
            {
                return result;
            }
            let mut members = Vec::new();
            let mut missing_byte_path = false;
            let mut text_path = false;
            for arm in union_arms(union) {
                if let Some(arg) = annotations::path_parameter(graph, module, arm) {
                    if graph.reads_builtin(module, arg, "bytes")
                        && annotations::path_record(graph, classes, "bytes").is_none()
                    {
                        missing_byte_path = true;
                        continue;
                    }
                    text_path |= graph.reads_builtin(module, arg, "str");
                }
                members.push(nested(arm)?);
            }
            // No builtin path returns bytes. An uninhabited bytes protocol
            // contributes no additional layouts to a text-or-bytes path
            // interface. Raw bytes still require a separate bytes arm.
            if missing_byte_path && !text_path {
                return Err(invalid(
                    "PathLike[bytes] needs a unique concrete bytes path implementation",
                ));
            }
            annotation_union(types, classes, members).ok_or_else(|| {
                invalid("finite unions support str | bytes and nullable exact types")
            })
        }
        _ => Err(invalid("unsupported type annotation")),
    }
}

/// Ruff replaces surrogate escapes with U+FFFD in its analysis AST. Reject those
/// source literals rather than silently compiling a different Python value.
pub(crate) fn check_string(
    value: ast::ExprStringLiteral<'_>,
    source: &str,
) -> StdResult<(), String> {
    for part in value.value().iter() {
        check_string_literal(part, source)?;
    }
    Ok(())
}

/// Checks each adjacent literal with its own raw prefix and content range.
fn check_string_literal(value: ast::StringLiteral<'_>, source: &str) -> StdResult<(), String> {
    if value.flags().prefix().is_raw() {
        Ok(())
    } else {
        check_string_escapes(&value, value.content_range(), source)
    }
}

/// Ruff decodes a lone surrogate to U+FFFD. Only that decoded character needs its spelling.
fn has_surrogate_escape(decoded: &str, range: TextRange, source: &str) -> bool {
    decoded.contains(char::REPLACEMENT_CHARACTER)
        && imre_ast::strings::replacements(&source[range])
            .any(|point| point != u32::from(char::REPLACEMENT_CHARACTER))
}

fn check_string_escapes(decoded: &str, range: TextRange, source: &str) -> StdResult<(), String> {
    if has_surrogate_escape(decoded, range, source) {
        return Err(diagnostic_message(
            source,
            &range,
            "surrogate string escapes are unsupported; strings must be valid UTF-8",
        ));
    }
    Ok(())
}

/// Captured iteration inputs; no first-class Python iterator value is exposed.
enum Iteration {
    Range(Vec<Expr>),
    Container {
        iterable: Expr,
        items: bool,
    },
    /// A nonescaping iterator whose local state is resumed by its consumer.
    Prepared(pipelines::Prepared),
}

/// Materialize the physical filename only when a checked operation needs a traceback.
enum LexicalFrame {
    Named(ast::name::Name),
    Positioned(Arc<ir::FixedFrame>),
}

/// The compiler only retains these facts while the handler's binding is unchanged.
struct CaughtException {
    slot: usize,
    builtin_class: Option<&'static str>,
    fields: processes::CapturedFields,
}

struct Checker<'a> {
    frame: LexicalFrame,
    discarded_result: Option<TextRange>,
    unhighlighted_call: Option<TextRange>,
    wrapper_link: std::cell::Cell<bool>,
    // These reads exist only while validating a statically impossible isinstance arm.
    unevaluated_views: Vec<(usize, Type)>,
    checking_declared_operand: bool,
    nonreturning_functions: &'a HashSet<usize>,
    /// The first operation whose execution requires a different representation. All
    /// later source operations still see the facts from the ordinary checker.
    unrepresented: std::cell::RefCell<Option<Failure>>,
    /// Stored short circuits whose selected value has immutable builtin truth.
    stable_selections: HashSet<TextRange>,
    /// Doctest prompts share an exec-style namespace until the case ends.
    interactive_names: bool,
    positional_pack: Option<(String, usize)>,
    context_handle: Option<Type>,
    fixed_tuple: Option<fixed_tuples::Call>,
    generator_item: Option<native_generators::Item>,
    generator_cleanup: bool,
    asynchronous: bool,
    /// Capture only the outer sum of an assignment with a neighboring sum.
    zip_sum_rhs: Option<TextRange>,
    fill_target: Option<TextRange>,
    zip_sums: HashMap<usize, zip_sums::Sum>,
    source: &'a phase::Source,
    graph: &'a SourceGraph,
    module: ModuleId,
    functions: &'a HashMap<DefinitionId, Signature>,
    classes: &'a ClassInfo<'a>,
    types: &'a Types,
    helpers: &'a Helpers,
    globals: &'a ModuleValues,
    inference: Option<&'a inference::Inference>,
    inferred_returns: Option<Vec<(Type, TextRange)>>,
    inferred_return_context: Option<Type>,
    refine_local_result: bool,
    return_declaration: Option<phase::TypeDeclaration>,
    /// An explicit return can still escape the enclosing cleanup.
    explicit_return: bool,
    discover_document_return: Option<Type>,
    comprehension_targets: HashSet<String>,
    comprehension_exports: Option<HashMap<String, usize>>,
    narrowed: assignments::Narrowed,
    regex_guards: Vec<(usize, regex::CaptureLayout)>,
    present_subscripts: Vec<ruff_text_size::TextRange>,
    regex_locals: HashMap<usize, regex::CaptureLayout>,
    /// Group dictionary locals whose complete set of reads resolves to capture slots.
    regex_fields: HashMap<usize, HashMap<String, usize>>,
    joined_lines: joined_lines::Plan,
    shadow_targets: HashSet<TextRange>,
    iteration_lists: HashMap<TextRange, Type>,
    sequence_copies: HashSet<TextRange>,
    consuming_lists: consuming_lists::Plan,
    named_generators: named_generators::Plan,
    group_list: Option<(TextRange, Box<Expr>)>,
    json_rows: HashSet<TextRange>,
    /// Stored fields known to be present at the current read, by receiver slot and field index.
    present_fields: Vec<records::PresentField>,
    /// Immutable module slots proven present in enclosing branch bodies.
    present_globals: Vec<usize>,
    caught_exceptions: Vec<CaughtException>,
    returns: Type,
    /// Inferred owners can acquire a new storage layout at an outermost plain assignment.
    inferred_owners: HashSet<usize>,
    /// Local list layouts chosen without element evidence during this inference pass.
    defaulted_lists: HashSet<usize>,
    /// Targets whose old layout cannot be read on an empty loop exit.
    terminal_loop_targets: HashSet<TextRange>,
    /// Annotations constrain later assignments to the same lexical slot.
    declared_slots: HashMap<usize, TypeDeclaration>,
    /// Fixed formals without a source declaration, such as implicit receivers and stubs.
    fixed_formals: Vec<usize>,
    /// Unstored RHS targets and cleared, handler-local bindings have no live layout.
    unstored_targets: HashSet<usize>,
    /// Fresh annotated lists whose inner lists may come from a document.
    document_list_sites: HashMap<usize, u32>,
    nullable_assignments: HashMap<String, Type>,
    /// Fresh store whose only handler assigns None to the same local.
    optional_handler_store: Option<TextRange>,
    /// Private module loop names that have an adjacent explicit deletion.
    module_loop_flags: HashMap<String, (TextRange, usize)>,
    bound_flags: HashMap<String, usize>,
    omitted_assert_locals: HashMap<String, unbound_locals::Binding>,
    omitted_assert_free: HashMap<String, unbound_locals::Binding>,
    names: HashMap<String, usize>,
    complex_pairs: HashMap<usize, [usize; 2]>,
    local_functions: HashMap<String, local_functions::Binding>,
    local_classes: HashMap<String, local_classes::Binding>,
    locals: Vec<Type>,
    assigned: assignments::Assigned,
    calls: HashSet<usize>,
    /// Nested bodies emitted as separate native functions.
    outlined: HashSet<TextRange>,
    binding_reads: std::cell::RefCell<HashSet<DefinitionId>>,
    class_namespace: Option<module_values::ClassNamespace>,
    default_reads: Option<Vec<caller_cache::DefaultId>>,
    loop_breaks: Vec<Option<LocalState>>,
    block_depth: usize,
    in_try_body: bool,
    in_finally: bool,
    reachable: bool,
    suite_imports: bool,
    module_scope: bool,
    class: Option<usize>,
    class_receiver: Option<String>,
    /// Parameters and class-body locals that take precedence over module and builtin lookup.
    shadowing_locals: HashSet<String>,
    super_method_owner: Option<usize>,
    iterator_source: Option<TextRange>,
    super_initializer: Option<records::BaseInitializer>,
    exception_formatter: Option<bool>,
    initializing: bool,
}

enum Suite<'a> {
    Block,
    Function(ast::StmtFunctionDef<'a>),
    Entry(&'a mut module_values::ModuleBlock),
}

impl<'a> Checker<'a> {
    fn function_body(
        &mut self,
        definition: ast::StmtFunctionDef<'_>,
        statements: ast::Suite<'_>,
        output: Option<&mut Vec<Statement>>,
    ) -> Result<bool, String> {
        let emitted = output.is_some();
        let falls = self.lower_function_suite(definition, statements, output)?;
        if emitted {
            self.source_reads().visit_body(statements);
        }
        Ok(falls)
    }

    fn source_reads(&mut self) -> crate::modules::SourceReads<'_> {
        self.graph
            .source_reads(self.module, &self.outlined, self.binding_reads.get_mut())
    }

    /// Move the function and the dependencies established while checking its operations together.
    fn completed_body(
        self,
        params: Vec<usize>,
        mut body: Vec<Statement>,
        cannot_return: bool,
    ) -> CompletedBody {
        unbound_locals::remove_unread_flags(&mut body, &self.bound_flags);
        (
            LoweredBody {
                function: ir::Function {
                    params,
                    returns: self.returns,
                    locals: self.locals,
                    body,
                },
                facts: FunctionFacts {
                    cannot_return,
                    calls: self.calls,
                    binding_reads: self.binding_reads.into_inner(),
                    default_reads: self.default_reads,
                },
            },
            self.zip_sums,
        )
    }

    fn new(
        graph: &'a SourceGraph,
        module: ModuleId,
        functions: &'a HashMap<DefinitionId, Signature>,
        classes: &'a ClassInfo<'a>,
        types: &'a Types,
        helpers: &'a Helpers,
        globals: &'a ModuleValues,
    ) -> Self {
        Self {
            frame: LexicalFrame::Named(ast::name::Name::new_static("<module>")),
            discarded_result: None,
            unhighlighted_call: None,
            wrapper_link: Default::default(),
            unevaluated_views: Vec::new(),
            checking_declared_operand: false,
            nonreturning_functions: &classes.nonreturning_functions,
            unrepresented: Default::default(),
            stable_selections: HashSet::new(),
            interactive_names: false,
            positional_pack: None,
            zip_sum_rhs: None,
            fill_target: None,
            asynchronous: false,
            context_handle: None,
            fixed_tuple: None,
            generator_item: None,
            generator_cleanup: false,
            zip_sums: HashMap::new(),
            source: &graph.modules[module].source,
            graph,
            module,
            functions,
            classes,
            types,
            helpers,
            globals,
            inference: None,
            inferred_returns: None,
            inferred_return_context: None,
            refine_local_result: false,
            return_declaration: None,
            explicit_return: false,
            discover_document_return: None,
            comprehension_targets: HashSet::new(),
            comprehension_exports: None,
            narrowed: assignments::Narrowed::new(),
            regex_guards: Vec::new(),
            present_subscripts: Vec::new(),
            regex_locals: HashMap::new(),
            regex_fields: HashMap::new(),
            joined_lines: joined_lines::Plan::default(),
            shadow_targets: HashSet::new(),
            iteration_lists: HashMap::new(),
            sequence_copies: HashSet::new(),
            consuming_lists: consuming_lists::Plan::default(),
            named_generators: named_generators::Plan::default(),
            group_list: None,
            json_rows: HashSet::new(),
            present_fields: Vec::new(),
            present_globals: Vec::new(),
            caught_exceptions: Vec::new(),
            returns: Type::None,
            inferred_owners: HashSet::new(),
            defaulted_lists: HashSet::new(),
            terminal_loop_targets: HashSet::new(),
            declared_slots: HashMap::new(),
            fixed_formals: Vec::new(),
            unstored_targets: HashSet::new(),
            document_list_sites: HashMap::new(),
            nullable_assignments: HashMap::new(),
            optional_handler_store: None,
            module_loop_flags: HashMap::new(),
            bound_flags: HashMap::new(),
            omitted_assert_locals: HashMap::new(),
            omitted_assert_free: HashMap::new(),
            names: HashMap::new(),
            complex_pairs: HashMap::new(),
            local_functions: HashMap::new(),
            local_classes: HashMap::new(),
            locals: Vec::new(),
            assigned: assignments::Assigned::default(),
            calls: HashSet::new(),
            outlined: HashSet::new(),
            binding_reads: Default::default(),
            class_namespace: None,
            default_reads: None,
            loop_breaks: Vec::new(),
            block_depth: 0,
            in_try_body: false,
            in_finally: false,
            reachable: true,
            suite_imports: true,
            module_scope: false,
            class: None,
            class_receiver: None,
            shadowing_locals: HashSet::new(),
            super_method_owner: None,
            iterator_source: None,
            super_initializer: None,
            exception_formatter: None,
            initializing: false,
        }
    }

    fn parameter_shadows_binding(&self, name: &str, ty: Type, bound: bool) -> bool {
        bound && ty == Type::Unrepresented && !self.module_scope && self.names.contains_key(name)
            || self.mapping_class_import(name)
            || match self.graph.modules[self.module].bindings.get(name) {
                Some(Binding::Value(_) | Binding::MemberValue(..) | Binding::TypeAlias(..)) => {
                    bound && !self.module_scope
                }
                Some(Binding::Definition(id)) => {
                    // A shadowed function may have no reachable body or native signature.
                    (bound || matches!(ty, Type::Callable(_)))
                        && self.graph.modules[id.module]
                            .parsed
                            .syntax()
                            .body()
                            .at(id.statement)
                            .is_function_def_stmt()
                }
                _ => false,
            }
    }

    fn function_statements<'s>(&self, definition: ast::StmtFunctionDef<'s>) -> ast::Suite<'s> {
        function_text::executable_body(
            definition.body(),
            docstring_literal(definition.body()).is_some(),
        )
    }

    /// Bind the declared parameter slots in native ABI order for inference and final lowering.
    fn bind_function_signature(
        &mut self,
        definition: ast::StmtFunctionDef<'_>,
        signature: &Signature,
        mut bound: impl FnMut(usize),
    ) -> Result<(), String> {
        self.positional_pack = None;
        self.returns = signature.returns;
        self.asynchronous = signature.asynchronous;
        self.method_context(signature.method);
        self.context_handle = self.classes.contexts.get(&signature.id).copied();
        self.shadow_targets = self.local_shadow_targets(definition.body());
        self.iteration_lists = self.iteration_list_joins(definition.body());
        self.sequence_copies = sequences::list_copies(definition, self.graph, self.module);
        self.generator_item = self.classes.producer_items.get(&signature.id).copied();
        self.return_declaration = definition
            .returns()
            .filter(|_| {
                self.generator_item.is_none()
                    && self.graph.modules[self.module].checks_source_contracts()
            })
            .map(|annotation| phase::TypeDeclaration {
                module: self.module,
                annotation: annotation.range(),
            });
        let parameters = closed_calls::parameters(definition.parameters());
        for (index, (parameter, layout)) in parameters.zip(&signature.params).enumerate() {
            // Static class operations still resolve through the specialized method body.
            // The ordinary bound adapter passes its owned class in the first ABI slot.
            let slot = if self.class_receiver.as_deref() == Some(parameter.name().as_str()) {
                self.hidden(layout.ty)
            } else {
                self.bind_parameter(
                    parameter,
                    layout.ty,
                    signature.parameter_declaration(index),
                    layout.default.as_ref(),
                )?
            };
            if !signature.inferred_formal(index) && !self.declared_slots.contains_key(&slot) {
                self.fixed_formals.push(slot);
            }
            if layout.kind == ParameterKind::Variadic && parameter.annotation().is_some() {
                self.positional_pack = Some((parameter.name().to_string(), slot));
            }
            if self.graph.reachable_only()
                && matches!(layout.ty, Type::Optional(_))
                && layout.default.is_some()
                && signature.method.is_some_and(|m| {
                    m.kind(self.classes.declarations) == crate::classes::MethodKind::Class
                })
                && self
                    .classes
                    .default_uses
                    .get_or_init(|| default_inputs::collect(self.classes))
                    .contains(&(self.module, parameter.name().range()))
            {
                self.assigned
                    .set_value_source(slot, Some(ValueSource::OmittedNone));
            }
            if layout.ty == Type::None
                && parameter.annotation().is_none()
                && self
                    .inference
                    .is_some_and(|inference| inference.none_default(signature.id, index))
            {
                self.assigned.set_value_source(
                    slot,
                    Some(ValueSource::NoneDefault {
                        function: signature.id,
                        index,
                        slot,
                    }),
                );
            }
            if self.types.element(layout.ty).is_some()
                && parameter.annotation().is_none()
                && self
                    .inference
                    .is_none_or(|inference| inference.inferred_parameter(signature.id, index))
            {
                self.assigned.set_value_source(
                    slot,
                    Some(ValueSource::InferredListParameter {
                        function: signature.id,
                        index,
                    }),
                );
            }
            bound(slot);
        }
        self.json_rows = self.private_json_rows(definition);
        self.plan_named_generators(definition.body());
        Ok(())
    }

    /// The index describes Python bindings. Checker slots also include
    /// compiler-created locals such as captured comprehension targets.
    fn unshadowed_builtin(&self, expression: ast::Expr<'_>, name: &str) -> bool {
        self.graph.reads_builtin(self.module, expression, name)
            && !self.names.contains_key(name)
            && !self.is_class_receiver(expression)
            && self.resolve(expression).is_none()
            && self.local_function_binding(expression).is_none()
    }

    fn builtin_name<'n>(&self, expression: ast::Expr<'n>) -> Option<&'n str> {
        let name = expression.as_name_expr()?.id();
        self.unshadowed_builtin(expression, name).then_some(name)
    }

    fn require_builtin(&self, expression: ast::Expr<'_>, name: &str) -> Result<(), String> {
        if self.unshadowed_builtin(expression, name) {
            Ok(())
        } else {
            Err(error(
                self.source,
                &expression,
                &format!("cannot determine which binding of '{name}' this read uses"),
            ))
        }
    }

    fn parameter_shadows_builtin(&self, name: &str) -> bool {
        (RESERVED.contains(&name) || BUILTIN_FUNCTIONS.contains(&name))
            && name.starts_with(|c: char| c.is_ascii_lowercase())
            && self.graph.modules[self.module]
                .bindings
                .get(name)
                .is_none_or(|&binding| {
                    self.graph.builtin_function_shadow(name, binding).is_some()
                        || binding == Binding::Intrinsic(Intrinsic::BuiltinsPrint)
                })
    }

    fn bind_parameter(
        &mut self,
        parameter: ast::Parameter<'_>,
        ty: Type,
        declaration: Option<TypeDeclaration>,
        default: Option<&Expr>,
    ) -> Result<usize, String> {
        let name = parameter.name().as_str();
        // An import publishes a module in the surrounding namespace,
        // including a child imported by its package. Neither source nor
        // intrinsic modules can capture a parameter inside the function.
        let import = matches!(
            self.graph.modules[self.module].bindings.get(name),
            Some(Binding::IntrinsicModule(_) | Binding::Module(_))
        );
        let slot = if self.initializing || import || self.parameter_shadows_builtin(name) {
            // The parameter shadows the module-level spelling for reads and calls.
            let slot = self.hidden(ty);
            self.names.insert(name.to_owned(), slot);
            self.shadowing_locals.insert(name.to_owned());
            slot
        } else {
            self.declare_binding(name, ty, &parameter, true, default)?
        };
        self.assigned.insert(slot);
        if let Some(declaration) = declaration {
            self.bind_declared_type(slot, declaration);
        }
        Ok(slot)
    }

    /// Reuses a slot only at its original type and prevents rebinding fixed call targets.
    fn declare(&mut self, name: &str, ty: Type, node: &impl Ranged) -> Result<usize, String> {
        self.declare_binding(name, ty, node, self.names.contains_key(name), None)
    }

    fn declare_binding(
        &mut self,
        name: &str,
        ty: Type,
        node: &impl Ranged,
        bound: bool,
        default: Option<&Expr>,
    ) -> Result<usize, String> {
        if self.module_scope
            && self.module == self.graph.entry
            && self.block_depth == 1
            && !bound
            && reserved_builtin_function(name)
            && matches!(
                ty,
                Type::Int | Type::Bool | Type::Float | Type::Str | Type::Bytes
            )
            && !self.graph.modules[self.module].bindings.contains_key(name)
            && function_scope::script_value_only(
                self.graph.modules[self.module].parsed.syntax().body(),
                name,
            )
        {
            self.shadowing_locals.insert(name.to_owned());
        }
        // Only the proven function-local target can shadow its module here.
        let shadow = !self.module_scope
            && !bound
            && !self.names.contains_key(name)
            && self.shadow_targets.contains(&node.range());
        let local = self.shadowing_locals.contains(name);
        let may_shadow = || {
            !self.module_scope
                && (self.block_depth == 0 || self.names.contains_key(name))
                && (local
                    || self.parameter_shadows_binding(name, ty, bound)
                    || default.is_some_and(Expr::is_unrepresented))
        };
        let binding = self.graph.modules[self.module].bindings.get(name);
        let private = self.comprehension_targets.contains(name);
        if self.module_scope && !private && binding == Some(&Binding::ConditionalValue) {
            return Err(self.unsupported_builtin("conditional module binding", node));
        }
        let conflicts = match binding {
            // The outer iterable was evaluated before entering this scope.
            // A private target never writes a global or replaces an import.
            _ if private => false,
            Some(&Binding::Value(site))
                if self.graph.modules[site.module]
                    .value_name_at(site)
                    .is_some() =>
            {
                // A function local may reuse the spelling. Refuse unsupported
                // targets if they could be writing through a global statement.
                if !local
                    && (self.module_scope
                        || !may_shadow()
                            && self.graph.session.may_update_global(
                                self.module,
                                name,
                                node.range(),
                            ))
                {
                    return Err(self.unsupported_global_target(name, node));
                }
                false
            }
            Some(Binding::Module(_) | Binding::IntrinsicModule(_) | Binding::Definition(_))
                if shadow =>
            {
                false
            }
            _ => binding.is_some() && !may_shadow(),
        };
        if reserved(name) && !BUILTIN_FUNCTIONS.contains(&name) && !local
            || conflicts
            || self.local_functions.contains_key(name)
            || self.local_classes.contains_key(name)
            || self.class_receiver.as_deref() == Some(name)
        {
            let failure = error(
                self.source,
                node,
                "rebinding a builtin, definition, or imported module is unsupported",
            );
            if self.module_scope
                && let Some(Binding::Definition(owner)) =
                    self.graph.modules[self.module].bindings.get(name)
                && self
                    .functions
                    .get(owner)
                    .is_some_and(|signature| signature.returns == Type::Unrepresented)
            {
                return Err(failure.classify(Kind::UnsupportedRepresentation));
            }
            return Err(failure);
        }
        if let Some(&slot) = self.names.get(name)
            && !self.unstored_targets.remove(&slot)
        {
            self.expect(self.locals[slot], ty, node)?;
            return Ok(slot);
        }
        let slot = self.hidden(ty);
        self.names.insert(name.to_owned(), slot);
        if shadow {
            self.shadowing_locals.insert(name.to_owned());
        }
        Ok(slot)
    }

    fn hidden(&mut self, ty: Type) -> usize {
        let slot = self.locals.len();
        self.locals.push(ty);
        slot
    }

    /// Reads a hidden binding at its storage type, without source-level narrowing.
    fn local(&self, slot: usize) -> Expr {
        Expr::local(slot, self.locals[slot])
    }

    fn unsupported_global_target(&self, name: &str, node: &impl Ranged) -> Failure {
        error(
            self.source,
            node,
            &format!(
                "this target cannot update shared global {name:?}. Use a separate `{name} = value` statement to update the global, or choose a different name for a local"
            ),
        )
    }

    fn classified_error(&self, kind: Kind, node: &impl Ranged, message: &str) -> Failure {
        error(self.source, node, message).classify(kind)
    }

    fn expect(&self, expected: Type, actual: Type, node: &impl Ranged) -> Result<(), String> {
        if expected == actual || expected == Type::Unrepresented {
            Ok(())
        } else if actual == Type::Unrepresented {
            Err(self.classified_error(
                Kind::UnsupportedRepresentation,
                node,
                "operand needs a runtime type check",
            ))
        } else {
            Err(Report::new(phase::exact_type(
                self.source.span(node),
                self.type_name(expected),
                self.type_name(actual),
            ))
            .classified(Kind::ExactType)
            .into())
        }
    }

    fn type_name(&self, ty: Type) -> String {
        self.types.describe(ty, &|id| {
            let class = &self.classes.declarations.definitions[id];
            format!(
                "{}.{}",
                self.graph.modules[class.definition.module].name, class.name
            )
        })
    }

    /// Field accesses and Python methods use the existing fixed record machinery;
    /// every other reference retains the canonical exception object.
    fn exception_record(value: Expr) -> Expr {
        if let Type::NamedException(class) = value.ty {
            Expr {
                ty: Type::Class(class),
                kind: ExprKind::Builtin(Builtin::ExceptionRecord, vec![value]),
            }
        } else {
            value
        }
    }

    fn writable_field_value(
        &self,
        attribute: ast::ExprAttribute<'_>,
        receiver: Expr,
    ) -> Result<(Expr, usize, Type), String> {
        let receiver = Self::exception_record(receiver);
        if let Type::ModuleSpec(id) = receiver.ty {
            let (field, ty) = self.module_spec_field(id, attribute)?;
            return Ok((receiver, field, ty));
        }
        if let Type::Class(class) = receiver.ty {
            if self.native_mock(class) && attribute.attr().as_str() == "return_value" {
                return Err(
                    self.unsupported_builtin("unittest.mock return value assignment", &attribute)
                );
            }
            let declaration = &self.classes.declarations.definitions[class];
            if let Some(children) = self.classes.child_sequences.get(&class)
                && declaration.fields[children.slot].name == attribute.attr().as_str()
                && !(self.class == Some(class)
                    && self.super_initializer.is_some()
                    && self.module == declaration.definition.module
                    && attribute.range() == children.target)
            {
                return Err(error(
                    self.source,
                    &attribute,
                    "a recursive child sequence is writable only in its first constructor assignment",
                ));
            }
            if let Some(&(field, target)) = self.classes.parent_links.get(&class)
                && declaration.fields[field].name == attribute.attr().as_str()
                && !(self.class == Some(class)
                    && self.super_initializer.is_some()
                    && self.module == declaration.definition.module
                    && attribute.range() == target)
            {
                return Err(error(
                    self.source,
                    &attribute,
                    "a recursive parent link is writable only in its first constructor assignment",
                ));
            }
            if self.classes.parsers.namespace(class) {
                return Err(error(
                    self.source,
                    &attribute,
                    "argparse namespace fields are read-only",
                ));
            }
            if declaration.fields.iter().any(|field| {
                field.name == attribute.attr().as_str()
                    && field.module != self.module
                    && self.graph.modules[field.module].is_bundled("uuid")
            }) {
                return Err(error(self.source, &attribute, "UUID fields are read-only"));
            }
            if declaration
                .dataclass
                .as_ref()
                .is_some_and(|options| options.frozen)
                && !(self.initializing && self.class == Some(class))
            {
                return Err(error(
                    self.source,
                    &attribute,
                    "frozen dataclass fields cannot be reassigned",
                ));
            }
            if self.classes.methods[class]
                .get(attribute.attr().as_str())
                .is_some_and(|signature| {
                    signature.method.unwrap().kind(self.classes.declarations)
                        == crate::classes::MethodKind::Property
                })
            {
                return Err(error(self.source, &attribute, "properties are read-only"));
            }
        }
        self.field_value(attribute, receiver)
    }

    /// Read the integer value of a bool or int without changing its stored type.
    fn integer_value(&self, value: Expr) -> Expr {
        if self.types.is_bool_or_int(value.ty) {
            Expr {
                ty: Type::Int,
                kind: ExprKind::Builtin(Builtin::UnionProject, vec![value]),
            }
        } else {
            powers::integer(value)
        }
    }

    fn unsupported_set_method(
        &self,
        attribute: ast::ExprAttribute<'_>,
        receiver: Option<Type>,
    ) -> Option<&'static str> {
        let operation = matches!(
            attribute.attr().as_str(),
            "__and__"
                | "__rand__"
                | "__or__"
                | "__ror__"
                | "__sub__"
                | "__rsub__"
                | "__xor__"
                | "__rxor__"
        );
        let name = match attribute.attr().as_str() {
            _ if operation => "set binary operator",
            "__iand__" | "__ior__" | "__isub__" | "__ixor__" => "set in-place operator",
            "union" => "set.union",
            "symmetric_difference" => "set.symmetric_difference",
            "difference_update" => "set.difference_update",
            "intersection_update" => "set.intersection_update",
            "symmetric_difference_update" => "set.symmetric_difference_update",
            "add" if self.unshadowed_builtin(attribute.value(), "set") => "set.add",
            "copy" => "set.copy",
            "issuperset" => "set.issuperset",
            "__iter__" => "set.__iter__",
            "__len__" => "set.__len__",
            "__class_getitem__" => "set.__class_getitem__",
            "pop" => "set.pop",
            "remove" => "set.remove",
            "update" if !matches!(receiver, Some(Type::Set(_))) => "set.update",
            "isdisjoint" => "set.isdisjoint",
            "issubset" => "set.issubset",
            _ => return None,
        };
        if matches!(receiver, Some(Type::Set(_)))
            || self.unshadowed_builtin(attribute.value(), "set")
        {
            return Some(name);
        }
        if matches!(receiver, Some(Type::FrozenStrings | Type::FrozenInts))
            || self.unshadowed_builtin(attribute.value(), "frozenset")
        {
            return Some(match attribute.attr().as_str() {
                _ if operation => name,
                "__class_getitem__" => "frozenset.__class_getitem__",
                "__iter__" => "frozenset.__iter__",
                "__len__" => "frozenset.__len__",
                "copy" => "frozenset.copy",
                "isdisjoint" => "frozenset.isdisjoint",
                "issubset" => "frozenset.issubset",
                "issuperset" => "frozenset.issuperset",
                "symmetric_difference" => "frozenset.symmetric_difference",
                "union" => "frozenset.union",
                _ => return None,
            });
        }
        None
    }

    fn unsupported_float_attribute(
        &self,
        attribute: ast::ExprAttribute<'_>,
        receiver: Type,
    ) -> Option<&'static str> {
        if receiver != Type::Float && !self.unshadowed_builtin(attribute.value(), "float") {
            return None;
        }
        match attribute.attr().as_str() {
            "real" | "imag" => Some("float components"),
            "fromhex" => Some("float.fromhex"),
            "hex" => Some("float.hex"),
            _ => None,
        }
    }

    /// Select a dynamic record member before ordinary fixed-field access.
    /// This lookup consumes the evaluated receiver exactly once, whether
    /// the member came from Python syntax or a literal format template.
    fn record_member(
        &mut self,
        receiver: Expr,
        attribute: ast::ExprAttribute<'_>,
    ) -> Result<std::ops::ControlFlow<Expr, Expr>, String> {
        if let Some(layouts) = self.types.exact_record_union(receiver.ty) {
            return self
                .read_union_attribute(layouts, receiver, attribute)
                .map(std::ops::ControlFlow::Break);
        }
        if let Some(field) = self.setup_field(receiver.ty, attribute.attr().as_str()) {
            return self
                .read_setup_field(receiver, attribute, field)
                .map(std::ops::ControlFlow::Break);
        }
        if let Type::Class(class) = receiver.ty
            && let Some(ty) = self.interface_data_type(class, attribute.attr().as_str())
        {
            return self
                .interface_data_read(attribute, class, receiver, ty)
                .map(std::ops::ControlFlow::Break);
        }
        if let Type::Class(class) = receiver.ty
            && (self.classes.methods[class].contains_key(attribute.attr().as_str())
                || self.implicit_documentation(class, attribute.attr().as_str())
                // Abstract descriptors have no executable entry here.
                // Dispatch through the finite set of concrete layouts.
                || (self.classes.declarations.definitions[class]
                    .abstract_methods.contains(attribute.attr().as_str()) &&
                    self.classes.has_concrete_subclasses(class))
                || (self.graph.receiver_method(attribute.attr().as_str())
                    && self.classes.declarations.definitions[class]
                        .concrete_methods
                        .contains(attribute.attr().as_str()))
                || (attribute.attr().as_str() == "__float__" && self.decimal_class(class))
                || matches!(
                    self.classes.declarations.definitions[class]
                        .static_bindings
                        .get(attribute.attr().as_str()),
                    Some(
                        crate::classes::ClassValue::Runtime { .. }
                            | crate::classes::ClassValue::String(_)
                            | crate::classes::ClassValue::ExceptionInteger(_)
                            | crate::classes::ClassValue::DisabledHash
                            | crate::classes::ClassValue::Strings { .. }
                    )
                ))
        {
            return self
                .class_attribute(attribute, class, Some(receiver), None)
                .map(std::ops::ControlFlow::Break);
        }
        Ok(std::ops::ControlFlow::Continue(receiver))
    }

    /// Read a field once, including when its value is the callee. A guard
    /// proves the slot is populated only at this load.
    fn loaded_field(
        &self,
        attribute: ast::ExprAttribute<'_>,
        receiver: Expr,
        field: usize,
        ty: Type,
    ) -> Expr {
        let member = if let ExprKind::Local(slot) = receiver.kind
            && matches!(ty, Type::Union(_) | Type::Optional(_) | Type::Class(_))
        {
            self.present_fields
                .iter()
                .rev()
                .find_map(|proof| match *proof {
                    records::PresentField::Projection {
                        owner,
                        receiver: owner_ty,
                        storage,
                        member,
                        read,
                    } if owner == (slot, field)
                        && receiver.ty == owner_ty
                        && storage == ty
                        && attribute.range() == read =>
                    {
                        Some(member)
                    }
                    _ => None,
                })
        } else {
            None
        };
        let value = Expr {
            ty,
            kind: ExprKind::Field(Box::new(receiver), field),
        };
        if let Some(member) = member {
            // The optional word still holds a tagged union after a
            // successful presence test. Decode its tag only after unwrap.
            let present = if let Some(payload) = self.types.payload(ty) {
                Expr {
                    ty: payload,
                    kind: ExprKind::Unwrap(Box::new(value)),
                }
            } else {
                value
            };
            if present.ty == member {
                return present;
            }
            if let (Type::Class(base), Type::Class(child)) = (present.ty, member) {
                debug_assert!(
                    self.classes.declarations.definitions[child]
                        .bases
                        .contains(&base)
                );
                return Expr {
                    ty: member,
                    kind: ExprKind::Builtin(Builtin::RecordView, vec![present]),
                };
            }
            debug_assert!(
                self.types
                    .members(present.ty)
                    .is_some_and(|arms| arms.contains(&member))
            );
            return Expr {
                ty: member,
                kind: ExprKind::Builtin(Builtin::UnionProject, vec![present]),
            };
        }
        if let Some(name) = attribute.value().as_name_expr()
            && let Some(&slot) = self.names.get(name.id())
            && self
                .present_fields
                .iter()
                .any(|guard| guard.proves(slot, field, attribute.range()))
            && let Some(payload) = self.types.payload(ty)
        {
            Expr {
                ty: payload,
                kind: ExprKind::Unwrap(Box::new(value)),
            }
        } else {
            value
        }
    }

    fn field_value(
        &self,
        attribute: ast::ExprAttribute<'_>,
        receiver: Expr,
    ) -> Result<(Expr, usize, Type), String> {
        if let Some(method) = self.unsupported_set_method(attribute, Some(receiver.ty)) {
            return Err(self.unsupported_builtin(method, &attribute));
        }
        if receiver.ty == Type::CodecInfo
            && matches!(
                attribute.attr().as_str(),
                "_is_text_encoding" | "incrementaldecoder" | "incrementalencoder"
            )
        {
            return Err(self.unsupported_builtin(attribute.attr().as_str(), &attribute));
        }
        if matches!(receiver.ty, Type::Coroutine(_)) && attribute.attr().as_str() == "cr_origin" {
            return Err(self.unsupported_builtin("coroutine.cr_origin", &attribute));
        }
        if let Some(name) = self.unsupported_float_attribute(attribute, receiver.ty) {
            return Err(self.unsupported_builtin(name, &attribute));
        }
        if receiver.ty == Type::BinaryIO && matches!(attribute.attr().as_str(), "name" | "mode") {
            return Err(self.unsupported_builtin("binary file metadata", &attribute));
        }
        if attribute.attr().as_str() == "readinto"
            && matches!(receiver.ty, Type::BinaryIO | Type::BytesIO)
        {
            return Err(self.unsupported_builtin("binary readinto", &attribute));
        }
        if receiver.ty == Type::BytesIO && attribute.attr().as_str() == "getbuffer" {
            return Err(self.unsupported_builtin("BytesIO.getbuffer", &attribute));
        }
        if receiver.ty == Type::BinaryIO && attribute.attr().as_str() == "writelines" {
            return Err(self.unsupported_builtin("binary writelines", &attribute));
        }
        if let Type::Class(class) = receiver.ty
            && self.native_mock(class)
            && self.module
                != self.classes.declarations.definitions[class]
                    .definition
                    .module
            && matches!(attribute.attr().as_str(), "_node" | "_nodes")
        {
            return Err(error(
                self.source,
                &attribute,
                "private native mock storage is not a Python attribute",
            ));
        }
        let receiver = if let Type::Class(class) = receiver.ty
            && self.native_mock(class)
            && Self::mock_state_member(attribute.attr().as_str())
        {
            self.mock_node(receiver, class)
        } else {
            receiver
        };
        let Type::Class(class) = receiver.ty else {
            if attribute.ctx() == ast::ExprContext::Store
                && let Some(Binding::Module(owner)) = self.resolve(attribute.value())
                && self.graph.modules[owner].is_program_source()
            {
                // All importers must observe the write to the same live namespace.
                return Err(self.unsupported_builtin("a module attribute write", &attribute));
            }
            if matches!(receiver.ty, Type::FunctionValue | Type::Callable(_))
                && self.types.has_reflected_functions()
                && let Err(reason) = self.function_list_layout(attribute.attr().as_str())
            {
                return Err(error(self.source, &attribute, &reason));
            }
            return Err(error(
                self.source,
                &attribute,
                "field access requires a fixed class instance",
            ));
        };
        let (field, ty) = self
            .declared_field(class, attribute.attr().as_str())
            .ok_or_else(|| {
                let record = &self.classes.declarations.definitions[class];
                if attribute.ctx() == ast::ExprContext::Store
                    && record.fields.is_empty()
                    && record.node().arguments().is_none()
                    && record.node().decorator_list().is_empty()
                    && self.graph.modules[record.definition.module].is_program_source()
                {
                    return self.unsupported_builtin("an instance dictionary write", &attribute);
                }
                self.missing_class_member(
                    class,
                    attribute.attr().as_str(),
                    &attribute,
                    "unknown field; dynamic attributes and first-class methods are unsupported",
                )
            })?;
        if attribute.ctx() == ast::ExprContext::Load
            && self.classes.children_slot(class, field)
            && !self
                .classes
                .child_sequence_reads
                .contains(&(self.module, attribute.range()))
        {
            return Err(error(
                self.source,
                &attribute,
                "a recursive child sequence cannot escape its owner",
            ));
        }
        if ty == Type::Unrepresented && attribute.ctx() == ast::ExprContext::Load {
            return Ok((receiver, field, self.read_field_type(class, field)?));
        }
        Ok((receiver, field, ty))
    }

    /// Inferred writable storage keeps its established BinaryIO contract.
    /// Local assignments separately remember when the current owner is an exact BytesIO.
    fn inferred_stream(value: Expr) -> Expr {
        if value.ty == Type::BytesIO {
            Expr {
                ty: Type::BinaryIO,
                kind: ExprKind::Builtin(Builtin::RecordView, vec![value]),
            }
        } else {
            value
        }
    }

    fn record_upcast(&self, from: Type, to: Type) -> bool {
        matches!((from, to), (Type::Class(child), Type::Class(parent)) if self.classes.parsers.child_of(child, parent) || self.classes.declarations.definitions[child].bases.contains(&parent))
    }

    /// Optional and finite-union promotions are explicit; containers stay invariant.
    fn coerce_expression(
        &self,
        value: Expr,
        expected: Type,
        site: ast::Expr<'_>,
    ) -> Result<Expr, String> {
        self.coerce(value, expected, &site)
    }

    fn coerce(&self, value: Expr, expected: Type, node: &impl Ranged) -> Result<Expr, String> {
        self.keep_module_list_layout(&value);
        if matches!(value.ty, Type::PythonAst(_))
            && let Some(view) = python_ast::coerce(&value, expected, self.types)
        {
            return Ok(view);
        }
        if value.ty == Type::JsonObject && documents::object_dict(self.types, expected) {
            self.require_writable_map(&value);
        }
        // A consumer of an existing mutable owner may populate it.
        if self.types.is_display_container(expected)
            && let Some(owner) = self.inferred_storage(&value)
        {
            owner.empty.set(false);
            owner.empty_keys.set(false);
        }
        if matches!(&value.kind, ExprKind::Builtin(Builtin::Unrepresented, _)) {
            return Ok(Expr {
                ty: expected,
                ..value
            });
        }
        if expected == Type::Unrepresented || value.ty == Type::Unrepresented {
            return match self.expect(expected, value.ty, node) {
                Ok(()) => Ok(value),
                Err(failure) if self.missing_operation(&failure) => Ok(Expr {
                    ty: expected,
                    ..Expr::unrepresented()
                }),
                Err(failure) => Err(failure),
            };
        }
        // Keep the ordinary nullable layout for an unconstrained lookup.
        // A direct read in a required stream context is validated against
        // all lowered writes by check_entry, before any native code is emitted.
        if matches!(value.kind, ExprKind::Builtin(Builtin::SysStdout, _))
            && self.types.payload(value.ty) == Some(Type::TextIO)
            && (expected == Type::TextIO || self.types.is_io_union(expected))
        {
            return self.coerce(
                Expr {
                    ty: Type::TextIO,
                    ..value
                },
                expected,
                node,
            );
        }
        if let Some(signature) = self.types.predicate_signature(expected) {
            if value.ty == expected {
                return Ok(value);
            }
            if (value.ty == signature || self.types.accepts_stream_callback(value.ty, signature))
                && let Some(function) = value.unbound_function()
                && self.functions.iter().any(|(&id, sig)| {
                    sig.id == function
                        && stream_guards::binary_predicate(self.graph, self.types, id, sig)
                })
            {
                return Ok(Expr {
                    ty: expected,
                    kind: ExprKind::Builtin(Builtin::RecordView, vec![value]),
                });
            }
            return Err(error(
                self.source,
                node,
                "expected a checked binary stream predicate",
            ));
        }
        if value.unbound_function().is_some()
            && self.types.accepts_stream_callback(value.ty, expected)
        {
            return Ok(typing::typed_function(value, expected));
        }
        if self.types.predicate_signature(value.ty) == Some(expected) {
            return Ok(Expr {
                ty: expected,
                kind: ExprKind::Builtin(Builtin::RecordView, vec![value]),
            });
        }
        if self.types.is_synchronous_callback(value.ty)
            && self.types.accepts_erased_function(expected)
        {
            let record = typing::typed_function(value, Type::FunctionValue);
            return self.coerce(record, expected, node);
        }
        if value.ty == Type::FunctionValue && self.types.is_synchronous_callback(expected) {
            return Ok(typing::typed_function(value, expected));
        }
        if value.ty == Type::FunctionRef && matches!(expected, Type::Callable(_)) {
            return Ok(typing::typed_function(value, expected));
        }
        if matches!(expected, Type::Document(_))
            || matches!(value.ty, Type::Document(_)) && expected == Type::Str
        {
            return self.document_coerce(value, expected, node);
        }
        if matches!(
            (value.ty, expected),
            (Type::FloatArray(Some(_)), Type::FloatArray(None))
                | (Type::FloatView(Some(_)), Type::FloatView(None))
                | (Type::ByteView(Some(_)), Type::ByteView(None))
                | (Type::FrozenStrings, Type::StringKeys)
        ) {
            return Ok(Expr {
                ty: expected,
                kind: ExprKind::Builtin(Builtin::RecordView, vec![value]),
            });
        }
        if value.ty == expected {
            return Ok(value);
        }
        if let Some(callback) = self.types.value_callback(expected)
            && self.types.payload(expected).is_some()
            && self.types.payload(expected) != Some(value.ty)
            && value.ty != Type::None
            && self.types.payload(value.ty).unwrap_or(value.ty) != callback
        {
            let data = self.coerce(value, Type::ObjectValue, node)?;
            return Ok(Expr {
                ty: expected,
                kind: ExprKind::Builtin(Builtin::UnionInject, vec![data]),
            });
        }
        let storage = self.types.payload(expected).unwrap_or(expected);
        if matches!(value.ty, Type::StringIO | Type::TextWrapper | Type::BytesIO)
            && (self.types.is_io_union(storage) || self.types.stream_records(storage).is_some())
        {
            let arm = if value.ty == Type::BytesIO {
                Type::BinaryIO
            } else {
                Type::TextIO
            };
            let stream = self.coerce(value, arm, node)?;
            return self.coerce(stream, expected, node);
        }
        if value.ty == Type::BytesIO
            && self.types.payload(expected).unwrap_or(expected) == Type::BinaryIO
        {
            return self.coerce(Self::inferred_stream(value), expected, node);
        }
        if self.types.payload(value.ty) == Some(Type::BytesIO)
            && self.types.payload(expected) == Some(Type::BinaryIO)
        {
            return Ok(Expr {
                ty: expected,
                kind: ExprKind::Builtin(Builtin::RecordView, vec![value]),
            });
        }
        let source = self.types.payload(value.ty);
        let target = self.types.payload(expected);
        // Literal domains refine values without changing their physical
        // words or ownership. A plain, immutable tuple can forget these
        // refinements in place. Preserve the nullable owner's null bit.
        if source.is_some() == target.is_some()
            && value.ty != expected
            && self.types.is_plain_tuple(source.unwrap_or(value.ty))
            && self.types.is_plain_tuple(target.unwrap_or(expected))
            && let Some(inputs) = self.types.fields(source.unwrap_or(value.ty))
            && let Some(outputs) = self.types.fields(target.unwrap_or(expected))
            && inputs.len() == outputs.len()
            && inputs
                .iter()
                .zip(&outputs)
                .all(|(&a, &b)| a == b || literals::domain_fits(self.types, a, b))
        {
            return Ok(Expr {
                ty: expected,
                kind: ExprKind::Builtin(Builtin::RecordView, vec![value]),
            });
        }
        // Keep optional promotion separate. A walrus must yield its
        // non-null RHS even when its slot also admits absence.
        if source.is_some() == target.is_some()
            && let (Some(source), Some(target)) = (
                self.types.members(source.unwrap_or(value.ty)),
                self.types.members(target.unwrap_or(expected)),
            )
            && source.iter().all(|&member| {
                target.contains(&member)
                    || target.iter().any(|&arm| self.record_upcast(member, arm))
            })
        {
            // The closed unions share runtime tags. Widening preserves the
            // original member and its owner rather than converting an IntEnum.
            return Ok(Expr {
                ty: expected,
                kind: ExprKind::Builtin(Builtin::UnionProject, vec![value]),
            });
        }
        if self.types.payload(value.ty) == Some(Type::Calendar(ir::CalendarType::DateTime))
            && self.types.payload(expected) == Some(Type::Calendar(ir::CalendarType::Date))
        {
            return Ok(Expr {
                ty: expected,
                kind: ExprKind::Builtin(Builtin::RecordView, vec![value]),
            });
        }
        if value.ty == Type::Calendar(ir::CalendarType::DateTime)
            && self.types.payload(expected).unwrap_or(expected)
                == Type::Calendar(ir::CalendarType::Date)
        {
            let date = Expr {
                ty: Type::Calendar(ir::CalendarType::Date),
                kind: ExprKind::Builtin(Builtin::RecordView, vec![value]),
            };
            return self.coerce(date, expected, node);
        }
        if self.types.wrapped_signature(value.ty) == Some(expected) {
            if self.types.partial_function(value.ty).is_some() {
                self.graph
                    .checked_partial_signature(self.module, node.range());
            }
            return Ok(Expr {
                ty: expected,
                kind: ExprKind::Builtin(Builtin::RecordView, vec![value]),
            });
        }
        if self.types.payload(expected) == Some(Type::TextOutput)
            && matches!(
                self.types.payload(value.ty),
                Some(Type::CodecWriter | Type::StringIO | Type::TextWrapper | Type::TextIO)
            )
        {
            // Optional stream handles share a zero None word and the same rooted object payload.
            return Ok(Expr {
                ty: expected,
                kind: ExprKind::Builtin(Builtin::RecordView, vec![value]),
            });
        }
        if matches!(
            value.ty,
            Type::CodecWriter | Type::StringIO | Type::TextWrapper | Type::TextIO
        ) && self.types.payload(expected).unwrap_or(expected) == Type::TextOutput
        {
            let stream = Expr {
                ty: Type::TextOutput,
                kind: ExprKind::Builtin(Builtin::RecordView, vec![value]),
            };
            return self.coerce(stream, expected, node);
        }
        if matches!(value.ty, Type::StringIO | Type::TextWrapper)
            && self.types.payload(expected).unwrap_or(expected) == Type::TextIO
        {
            let stream = Expr {
                ty: Type::TextIO,
                kind: ExprKind::Builtin(Builtin::TextStreamView, vec![value]),
            };
            return self.coerce(stream, expected, node);
        }
        if expected == Type::StringIterable
            && (self.types.element(value.ty) == Some(Type::Str)
                || self.types.var_tuple_element(value.ty) == Some(Type::Str)
                || self
                    .types
                    .fields(value.ty)
                    .is_some_and(|fields| fields.iter().all(|t| *t == Type::Str)))
        {
            return Ok(Expr {
                ty: expected,
                kind: ExprKind::Builtin(Builtin::UnionInject, vec![value]),
            });
        }
        if let Some(source) = self.types.var_tuple_element(value.ty)
            && let Some(target) = self.types.var_tuple_element(expected).or_else(|| {
                self.types
                    .members(expected)?
                    .into_iter()
                    .find_map(|arm| self.types.var_tuple_element(arm))
            })
            && source != target
            && self.types.tuple_item_view(source, target)
        {
            let view = Expr {
                ty: self.types.var_tuple(target),
                kind: ExprKind::Builtin(Builtin::RecordView, vec![value]),
            };
            return self.coerce(view, expected, node);
        }
        if self.types.is_plain_tuple(value.ty)
            && let Some(item) = self
                .types
                .collection_item(expected)
                .and_then(|_| self.types.sequence_tuple_element(expected))
                .or_else(|| self.types.sequence_with_record(expected))
                .or_else(|| self.types.text_or_sequence(expected).then_some(Type::Str))
        {
            let tuple = self.coerce(value, self.types.var_tuple(item), node)?;
            return self.coerce(tuple, expected, node);
        }
        if let Some(element) = self.types.var_tuple_element(expected)
            && self.types.variable_tuple_view(value.ty, element)
        {
            return Ok(Expr {
                ty: expected,
                kind: ExprKind::Builtin(Builtin::RecordView, vec![value]),
            });
        }
        if expected == Type::ObjectValue {
            // Only this exact, top-level callable shape may enter an
            // erased slot. The final IR pass proves all its actual targets.
            if self.object_value_supported(value.ty)
                // The nullable word is either absent or an existing view.
                // BoxValue normalizes both without nesting object handles.
                || self.types.payload(value.ty) == Some(Type::ObjectValue)
                || (self.types.has_reflected_functions()
                    && self.types.nullary_object_callback(value.ty))
            {
                return Ok(value.into_object_value());
            }
            if let Some(adapter) = self.boxed_result_adapter(&value) {
                return Ok(Expr {
                    ty: self.types.callable(Vec::new(), Type::ObjectValue),
                    kind: ExprKind::Builtin(Builtin::BoxedResultCallable(adapter), vec![value]),
                }
                .into_object_value());
            }
            // Every value satisfies object, even when the fixed view cannot carry it.
            return Err(self.classified_error(
                Kind::UnsupportedRepresentation,
                node,
                "operand has no fixed native type. Use a concrete type",
            ));
        }
        let view_type = self.types.payload(expected).unwrap_or(expected);
        if let Some(entries) = self.types.read_only_entries(view_type)
            && self.can_view_mapping(value.ty, entries)
        {
            let view = Expr {
                ty: view_type,
                kind: ExprKind::Builtin(Builtin::DictAsBase, vec![value]),
            };
            return if expected == view.ty {
                Ok(view)
            } else {
                Ok(Expr {
                    ty: expected,
                    kind: ExprKind::Present(Box::new(view)),
                })
            };
        }
        if let (Some(source), Some(destination)) = (
            self.types.directory_value(value.ty),
            self.types.directory_value(expected),
        ) && self.types.join(source, destination) == Some(destination)
        {
            return Ok(Expr {
                ty: expected,
                kind: ExprKind::Builtin(Builtin::DirectoryContextView, vec![value]),
            });
        }
        if let Type::Class(_) = value.ty
            && let Some(parent) = self.types.members(expected).and_then(|members| {
                members
                    .into_iter()
                    .find(|&arm| self.record_upcast(value.ty, arm))
            })
        {
            // Project the subclass through the ordinary record view before
            // tagging it. The original descriptor and address stay intact.
            let view = self.coerce(value, parent, node)?;
            return Ok(Expr {
                ty: expected,
                kind: ExprKind::Builtin(Builtin::UnionInject, vec![view]),
            });
        }
        // A callback returning a child record already uses its parent's
        // pointer ABI. Keep the actual callable owner and exact arguments.
        if self.types.is_synchronous_callback(value.ty) {
            let target = self.types.payload(expected).unwrap_or(expected);
            let callback = self.types.callable_arm(target).unwrap_or(target);
            if self.types.is_synchronous_callback(callback)
                && callback != value.ty
                && let Some((source, child)) = self.types.signature(value.ty)
                && let Some((params, parent)) = self.types.signature(callback)
                && source == params
                && self.record_upcast(child, parent)
                && !self.types.is_value_struct(child)
                && !self.types.is_value_struct(parent)
            {
                let view = typing::typed_function(value, callback);
                return if callback == expected {
                    Ok(view)
                } else {
                    self.coerce(view, expected, node)
                };
            }
        }
        if self.record_upcast(value.ty, expected) {
            return Ok(Expr {
                ty: expected,
                kind: ExprKind::Builtin(Builtin::RecordView, vec![value]),
            });
        }
        let target = self.types.payload(expected).unwrap_or(expected);
        if value.ty == Type::JsonRoot && expected == Type::JsonValue {
            return Err(self.unsupported_builtin("JSON document insertion", node));
        }
        if matches!(value.ty, Type::JsonValue | Type::JsonRoot)
            && (target == value.ty
                || matches!(
                    target,
                    Type::JsonObject | Type::Int | Type::Str | Type::Bool | Type::Float
                )
                || self.types.element(target) == Some(Type::JsonObject))
        {
            return Ok(json::select(value, expected, None, None));
        }
        if (self.types.is_default_sequence_dict(value.ty)
            || self.types.is_counter(value.ty)
            || self.types.is_ordered_dict(value.ty))
            && !self.types.is_default_sequence_dict(expected)
            && !self.types.is_counter(expected)
            && !self.types.is_ordered_dict(expected)
            && self.types.mapping(value.ty) == self.types.mapping(expected)
        {
            return Ok(Expr {
                ty: expected,
                kind: ExprKind::Builtin(Builtin::DictAsBase, vec![value]),
            });
        }
        if matches!(value.ty, Type::StrEnum(_)) && expected == Type::Str {
            return Err(error(
                self.source,
                node,
                "passing a StrEnum as plain str requires str(member) or member.value",
            ));
        }
        if let Some(member) = literals::bool_member(self.types, expected, &value) {
            return self.coerce(literals::view(value, member), expected, node);
        }
        if literals::accepts(self.types, expected, &value)
            || self.globals.literal_fits(self.types, &value, expected)
        {
            return Ok(literals::view(value, expected));
        }
        let payload = self.types.payload(value.ty).unwrap_or(value.ty);
        let scalar = match payload {
            Type::StrLiteral(_) => Some(Type::Str),
            Type::IntLiteral(_) => Some(Type::Int),
            Type::BoolLiteral(_) => Some(Type::Bool),
            _ => None,
        };
        if let Some(scalar) = scalar
            && self
                .types
                .members(self.types.payload(expected).unwrap_or(expected))
                .is_some_and(|members| members.contains(&scalar))
        {
            let widened = if value.ty == payload {
                scalar
            } else {
                self.types.optional(scalar)
            };
            return self.coerce(literals::view(value, widened), expected, node);
        }
        let exception_upcast = match (value.ty, expected) {
            (Type::NamedException(child), Type::NamedException(parent)) => {
                self.classes.declarations.subclass(child, parent)
            }
            (
                Type::ImportException | Type::TimeoutExpired | Type::NamedException(_),
                Type::Exception,
            ) => true,
            _ => false,
        };
        if exception_upcast {
            return Ok(Expr {
                ty: expected,
                kind: ExprKind::Builtin(
                    Builtin::process(ir::ProcessOperation::ExceptionView),
                    vec![value],
                ),
            });
        }
        if let Some(payload) = self.types.payload(expected) {
            if let Some(actual) = self.types.payload(value.ty)
                && self.types.stream_widens(actual, payload)
            {
                return Ok(Expr {
                    ty: expected,
                    kind: ExprKind::Builtin(Builtin::RecordView, vec![value]),
                });
            }
            if let Some(actual) = self.types.payload(value.ty)
                && literals::domain_fits(self.types, actual, payload)
            {
                return Ok(literals::view(value, expected));
            }
            if let Some(actual) = self.types.payload(value.ty)
                && self
                    .types
                    .members(payload)
                    .is_some_and(|members| members.contains(&actual))
            {
                return Ok(Expr {
                    ty: expected,
                    kind: ExprKind::Builtin(Builtin::UnionInject, vec![value]),
                });
            }
            let kind = if value.ty == Type::None {
                ExprKind::Absent(Box::new(value))
            } else {
                ExprKind::Present(Box::new(self.coerce(value, payload, node)?))
            };
            return Ok(Expr { ty: expected, kind });
        }
        // Adding concrete stream wrappers never changes the owner or tag
        // of a previously checked stream. Dropping a record arm is unsafe.
        // Both native sequence owners retain their tags on the way into
        // a wider union. Require exact items, including mutable child lists.
        if self.types.stream_widens(value.ty, expected)
            || self
                .types
                .sequence_with_record(expected)
                .is_some_and(|item| {
                    self.types.sequence_union_element(value.ty) == Some(item)
                        && self.types.sequence_tuple_element(value.ty) == Some(item)
                })
        {
            return Ok(Expr {
                ty: expected,
                kind: ExprKind::Builtin(Builtin::RecordView, vec![value]),
            });
        }
        if self
            .types
            .members(expected)
            .is_some_and(|members| members.contains(&value.ty))
        {
            return Ok(Expr {
                ty: expected,
                kind: ExprKind::Builtin(Builtin::UnionInject, vec![value]),
            });
        }
        self.expect(expected, value.ty, node)?;
        unreachable!("mismatched exact types return an error")
    }

    /// A terminating call supplies no value to the destination that follows it.
    fn coerce_supplied_result(
        &self,
        value: Expr,
        expected: Type,
        node: &impl Ranged,
    ) -> Result<Expr, String> {
        if self.terminating_call(&value) {
            Ok(value)
        } else {
            self.coerce(value, expected, node)
        }
    }

    /// Adapt an evaluated argument to the target's concrete or private representation.
    fn coerce_argument_value(
        &mut self,
        value: Expr,
        expected: Type,
        site: ast::Expr<'_>,
    ) -> Result<Expr, String> {
        if self.types.is_len_argument(expected) {
            self.pack_len_value(value, &site)
        } else if self.types.is_callback_argument(expected) {
            self.pack_callback_value(value, site, expected)
        } else {
            self.coerce(value, expected, &site)
        }
    }

    /// Context determines empty literals and optional elements at storage boundaries.
    fn expr_expected(&mut self, expression: ast::Expr<'_>, expected: Type) -> Result<Expr, String> {
        self.expr_expected_from(expression, expected, None)
    }

    fn expr_expected_from(
        &mut self,
        expression: ast::Expr<'_>,
        expected: Type,
        declaration: Option<TypeDeclaration>,
    ) -> Result<Expr, String> {
        self.expr_in_context(
            expression,
            expected,
            |_, _| false,
            Self::coerce_expression,
            declaration,
        )
    }

    /// Only a concrete, successfully checked value can refine a ty diagnostic.
    fn native_type_proof(&self, value: &Expr, expected: Type) -> bool {
        self.inference.is_none()
            && !value.is_unrepresented()
            && self.unrepresented.borrow().is_none()
            && !matches!(expected, Type::Unrepresented | Type::ObjectValue)
            && value.ty == expected
    }

    fn checked_native_operand(&self, operand: TextRange, declaration: TypeDeclaration) {
        self.graph.checked_native_type(
            self.module,
            crate::analysis::CheckedDiagnostic::NativeOperand {
                operand,
                module: declaration.module,
                annotation: declaration.annotation,
            },
        );
    }

    fn annotated_local_value(
        &mut self,
        source: ast::Expr<'_>,
        expected: Type,
        declaration: TypeDeclaration,
    ) -> Result<Expr, String> {
        let checked = self.with_declared_operand(|checker| {
            checker.expr_in_context(
                source,
                expected,
                |_, _| false,
                |checker, value, expected, site| {
                    checker.coerce_supplied_result(value, expected, &site)
                },
                Some(declaration),
            )
        });

        if let Ok(value) = &checked
            && self.native_type_proof(value, expected)
        {
            self.checked_native_operand(source.range(), declaration);
        }
        checked
    }

    /// A partial can accept a sentinel in place of a parameter. Preserve its type
    /// while checking ordinary operands in the declared parameter's context.
    fn expr_expected_or(
        &mut self,
        expression: ast::Expr<'_>,
        expected: Type,
        alternative: Option<Type>,
    ) -> Result<Expr, String> {
        self.expr_expected_if(expression, expected, |_, ty| alternative == Some(ty))
    }

    fn sequence_operand(&mut self, operand: ast::Expr<'_>, expected: Type) -> Result<Expr, String> {
        self.expr_expected_if(operand, expected, |checker, ty| {
            checker.types.sequence_layout(ty) == expected
        })
    }

    /// Preserve a permitted alternative for a caller that supplies its own conversion.
    fn expr_expected_if(
        &mut self,
        expression: ast::Expr<'_>,
        expected: Type,
        alternative: impl Fn(&Self, Type) -> bool,
    ) -> Result<Expr, String> {
        self.expr_in_context(
            expression,
            expected,
            alternative,
            Self::coerce_expression,
            None,
        )
    }

    /// Lower operands normally and let the destination check the resulting value.
    fn expr_in_context(
        &mut self,
        expression: ast::Expr<'_>,
        expected: Type,
        alternative: impl Fn(&Self, Type) -> bool,
        coerce: impl Fn(&Self, Expr, Type, ast::Expr<'_>) -> Result<Expr, String>,
        declaration: Option<TypeDeclaration>,
    ) -> Result<Expr, String> {
        self.expr_in_context_for(
            expression,
            expected,
            alternative,
            |checker, value, ty, site| coerce(checker, value, ty, site),
            declaration,
        )
    }

    fn expr_in_context_for(
        &mut self,
        expression: ast::Expr<'_>,
        expected: Type,
        alternative: impl Fn(&Self, Type) -> bool,
        coerce: impl Fn(&mut Self, Expr, Type, ast::Expr<'_>) -> Result<Expr, String>,
        declaration: Option<TypeDeclaration>,
    ) -> Result<Expr, String> {
        let coerce = |checker: &mut Self, value, ty, site: ast::Expr<'_>| {
            coerce(checker, value, ty, site).map_err(|e| e.expected_from(declaration, site.range()))
        };
        let target = self.types.payload(expected).unwrap_or(expected);
        let mut concrete = self.types.sequence_layout(target);
        if expression.is_list_expr()
            && let Some(item) = self.types.collection_input(target)
        {
            // A list display already tells us which tag to construct, even
            // when there are no items from which to infer a storage layout.
            concrete = self.types.list(item);
        }

        if expression.is_set_expr()
            && let Some(item) = self.types.set_collection_item(target)
        {
            concrete = self.types.set(item);
        }
        if declaration.is_some()
            && let Some(value) = self.tomllib_expression(expression, Some(concrete))?
        {
            return coerce(self, value, expected, expression);
        }
        if matches!(expected, Type::ContextVar(_))
            && let ast::ExprKind::Call(call) = expression.classify()
            && self.resolve(call.func()) == Some(Binding::Intrinsic(Intrinsic::ContextVar))
        {
            return self.context_constructor(call, self.types.context_value(expected));
        }
        if let Some(name) = self.unbound_assert_root(expression) {
            return self.omitted_assert_read(name, Some(expected), expression);
        }
        if self.present_subscripts.contains(&expression.range()) {
            let value = self.expr(expression)?;
            if self.types.payload(value.ty) == Some(expected) {
                return Ok(Expr {
                    ty: expected,
                    kind: ExprKind::Unwrap(Box::new(value)),
                });
            }
            return coerce(self, value, expected, expression);
        }
        if self.types.is_len_argument(expected) || self.types.is_callback_argument(expected) {
            let value = self.expr(expression)?;
            // A partial consumes its marker before the target's own argument ABI.
            // Keep the evaluated value so a lookup or callback runs exactly once.
            return if alternative(self, value.ty) {
                Ok(value)
            } else {
                self.coerce_argument_value(value, expected, expression)
            };
        }
        // A record can carry user fields with distinct types. An expected scalar type
        // permits reading such a field; the runtime checks its actual representation.
        if let ast::ExprKind::Attribute(attr) = expression.classify()
            && let ast::ExprKind::Name(owner) = attr.value().classify()
            && self
                .names
                .get(owner.id())
                .is_some_and(|&slot| self.locals[slot] == Type::LogRecord)
            && matches!(
                self.types.payload(expected).unwrap_or(expected),
                Type::Str | Type::Int | Type::Float | Type::Bool | Type::Bytes | Type::None
            )
        {
            let record = self.expr(attr.value())?;
            return Ok(logging_records::op(
                ir::LogRecordOperation::Read,
                expected,
                vec![record, unpacking::string(attr.attr().as_str())],
            ));
        }
        // During signature discovery a live display can supply a
        // native dict to a parameter annotated dict[str, Any]. Let
        // the caller check that layout before lowering the final ABI.
        if self.inference.is_some()
            && expected == Type::JsonObject
            && !documents::constant(expression)
            && documents::plain_display(expression)
        {
            let value =
                self.expr_expected(expression, self.types.dict(Type::Str, Type::ObjectValue))?;
            return coerce(self, value, expected, expression);
        }
        if expected == Type::JsonObject
            && matches!(expression.classify(), ast::ExprKind::Dict(_))
            && documents::constant(expression)
        {
            let doc = self.document_literal(expression, documents::MAP)?.unwrap();
            return Ok(documents::op(
                ir::DocumentOp::FreezeMap,
                expected,
                vec![doc],
            ));
        }
        if matches!(expected, Type::Document(_))
            && let Some(value) = self.document_literal(expression, expected)?
        {
            return Ok(value);
        }
        if (concrete == Type::BuiltinClass
            || self
                .types
                .members(concrete)
                .is_some_and(|arms| arms.contains(&Type::BuiltinClass)))
            && let Some(class) = self.class_reference(expression)
        {
            let value = self.record_class_object(class);
            return coerce(self, value, expected, expression);
        }
        if self.types.constructor_base(concrete).is_none() {
            self.reject_class_receiver_value(expression)?;
        }
        if self.types.element(expected) == Some(Type::Str)
            && let Some(separator) = self.joined_lines.start_buffer(expression.range())
        {
            return Ok(Expr {
                ty: expected,
                kind: ExprKind::Builtin(
                    Builtin::JoinBufferNew,
                    vec![Expr {
                        ty: Type::Str,
                        kind: ExprKind::Str(separator),
                    }],
                ),
            });
        }
        if let ast::ExprKind::Call(call) = expression.classify()
            && let Some(arguments) = call.arguments().args().split_first()
            && self.is_defaultdict_constructor(call.func())
            && let Some(raised) = self.defaultdict_factory_error(call, arguments, expected)?
        {
            return Ok(raised);
        }
        if let ast::ExprKind::Call(call) = expression.classify()
            && let Some(shape) = self.types.mapping(concrete)
            && concrete == self.types.dict(shape.0, shape.1)
            && let Some(result) = self.copied_factory_mapping(call, shape)?
        {
            return coerce(self, result, expected, expression);
        }
        if let ast::ExprKind::Call(call) = expression.classify()
            && let Some(shape) = self.types.mapping(concrete)
            && let Some(result) = self.fromkeys_call(call, Some(shape))?
        {
            return coerce(self, result, expected, expression);
        }
        if concrete == Type::StringIterable
            && matches!(expression.classify(), ast::ExprKind::List(_))
        {
            concrete = self.types.list(Type::Str);
        }
        if matches!(expression.classify(), ast::ExprKind::List(_))
            && let Some(members) = self.types.members(concrete)
        {
            let mut lists = members
                .into_iter()
                .filter(|&ty| self.types.element(ty).is_some());
            if let (Some(list), None) = (lists.next(), lists.next()) {
                concrete = list;
            }
        }
        // Pass the sole typed callback signature down to a callable
        // literal even when text or None is also accepted here.
        if let Some(callback @ Type::Callable(_)) = self.types.callable_arm(expected)
            && matches!(
                self.types.members(concrete).as_deref(),
                Some([Type::Str, _])
            )
            && (self.class_reference(expression).is_some()
                || expression.is_lambda_expr()
                || matches!(self.resolve(expression), Some(Binding::Definition(id)) if self.functions.contains_key(&id)))
        {
            concrete = callback;
        }
        if self.types.accepts_erased_function(expected)
            && let Some(Binding::Definition(id)) = self.resolve(expression)
            && let Some(signature) = self.functions.get(&id)
            && signature
                .params
                .iter()
                .any(|p| !p.kind.accepts_positional())
        {
            let value =
                self.callable_value(signature, None, Some(Type::FunctionValue), &expression)?;
            return coerce(self, value, expected, expression);
        }
        if matches!(concrete, Type::Callable(_)) {
            if let Some(base) = self.types.constructor_base(concrete) {
                // A quoted typing.cast returns its operand. Pass the expected
                // constructor signature to that operand and verify its actual
                // class. The text of a cast cannot prove compatibility.
                let operand = if let Some((target, value)) = self.quoted_cast(expression)
                    && self.class_reference(value).is_some()
                {
                    check_string(target, self.source)?;
                    value
                } else {
                    expression
                };
                let value = if let Some(class) = self.class_reference(operand) {
                    self.record_constructor_value(class, base, concrete, operand)?
                } else {
                    self.expr(expression)?
                };
                // Optional factories also accept an absent value or an
                // already-checked optional factory with the same signature.
                if value.ty != concrete
                    && !(self.types.payload(expected) == Some(concrete)
                        && (value.ty == Type::None || value.ty == expected))
                {
                    return Err(error(
                        self.source,
                        &expression,
                        "expected a compatible record class constructor",
                    ));
                }
                return coerce(self, value, expected, expression);
            }
            if let Some(class) = self.class_reference(expression)
                && let Some((params, result @ Type::Class(base))) = self.types.signature(concrete)
                && self.types.callable(params.clone(), result) == concrete
            {
                let value = self.positional_factory(class, base, concrete, params, expression)?;
                return coerce(self, value, expected, expression);
            }
            let binding = self.resolve(expression);
            if binding == Some(Binding::Intrinsic(Intrinsic::JsonLoads)) {
                let value = self.json_load_callable(None, Some(concrete), &expression)?;
                return coerce(self, value, expected, expression);
            }
            if let Some(Binding::Intrinsic(
                op @ (Intrinsic::Copy(_)
                | Intrinsic::RmTree
                | Intrinsic::Move
                | Intrinsic::DestInSrc),
            )) = binding
            {
                let value = self.shutil_function_value(op, Some(concrete), expression)?;
                return coerce(self, value, expected, expression);
            }
            if let Some(Binding::Definition(definition)) = binding
                && let Some(signature) = self.functions.get(&definition)
            {
                let value = self.callable_value(signature, None, Some(concrete), &expression)?;
                let value = coerce(self, value, expected, expression)?;
                return Ok(value);
            }
            if let ast::ExprKind::Attribute(attribute) = expression.classify()
                && self.resolve(expression).is_none()
            {
                if let Some(class) = self.class_reference(attribute.value()) {
                    let value = self.class_attribute(attribute, class, None, Some(concrete))?;
                    return coerce(self, value, expected, expression);
                }
                let receiver = Self::weak_target(self.expr(attribute.value())?);
                if let Some(wrapped) = self.callable_attribute(&receiver, attribute)? {
                    return self.coerce(wrapped, expected, &expression);
                }
                if matches!(
                    receiver.ty,
                    Type::BinaryIO
                        | Type::BytesIO
                        | Type::TextIO
                        | Type::TextWrapper
                        | Type::StringIO
                ) && attribute.attr().as_str() == "readline"
                {
                    let value = self.readline_value(receiver, attribute)?;
                    return self.coerce(value, expected, &expression);
                }
                if receiver.ty == Type::JsonDecoder && attribute.attr().as_str() == "decode" {
                    let value =
                        self.json_load_callable(Some(receiver), Some(concrete), &expression)?;
                    return coerce(self, value, expected, expression);
                }
                if let Some(element) = self.types.deque_element(receiver.ty) {
                    let value = self.deque_attribute(attribute, receiver, element)?;
                    return coerce(self, value, expected, expression);
                }
                if let Some(field) = self.partial_attribute(&receiver, attribute.attr().as_str()) {
                    return self.coerce(field, expected, &expression);
                }
                if let Type::Class(class) = receiver.ty
                    && self.classes.declarations.definitions[class]
                        .fields
                        .iter()
                        .any(|field| field.name == attribute.attr().as_str())
                {
                    let (owner, field, ty) = self.field_value(attribute, receiver)?;
                    let value = self.loaded_field(attribute, owner, field, ty);
                    return coerce(self, value, expected, expression);
                }
                if let Type::Class(class)
                | Type::IntEnum(class)
                | Type::StrEnum(class)
                | Type::Enum(class) = receiver.ty
                {
                    let value =
                        self.class_attribute(attribute, class, Some(receiver), Some(concrete))?;
                    return coerce(self, value, expected, expression);
                }
                return Err(error(
                    self.source,
                    &expression,
                    "expected a fixed bound method",
                ));
            }
        }
        let value = match expression.classify() {
            ast::ExprKind::Dict(dict)
                if concrete == Type::Unrepresented && dict.items().is_empty() =>
            {
                self.defer_layout_error(&expression);
                Expr::unrepresented()
            }
            ast::ExprKind::Dict(dict)
                if let Some(entries) = self.types.read_only_entries(concrete) =>
            {
                if entries.0 == Type::ObjectValue
                    && dict.items().iter().any(|pair| pair.key.is_none())
                {
                    return Err(
                        self.unsupported_builtin("expansion into a boxed-key mapping", &dict)
                    );
                }
                let value = self.dictionary(dict, Some(entries), None)?;
                self.coerce(value, concrete, &expression)?
            }
            ast::ExprKind::DictComp(_)
                if let Some((key, value)) = self.types.read_only_entries(concrete) =>
            {
                let owner = self.comprehension(expression, Some(self.types.dict(key, value)))?;
                self.coerce(owner, concrete, &expression)?
            }
            ast::ExprKind::Lambda(lambda) if concrete == Type::Unrepresented => {
                self.lambda_value(lambda, None, None)?
            }
            ast::ExprKind::Lambda(lambda) => {
                let (params, returns) = self.types.signature(concrete).ok_or_else(|| {
                    error(
                        self.source,
                        &lambda,
                        "a lambda requires an exact Callable context",
                    )
                })?;
                self.lambda_value(lambda, Some(params), Some(returns))?
            }
            ast::ExprKind::Named(named) => { self.named_expression(named, Some(expected)) }?,
            ast::ExprKind::If(value) => self.conditional(value, Some(expected), declaration)?,
            ast::ExprKind::BoolOp(value) => self.boolean_value(value, Some(expected))?,
            ast::ExprKind::Subscript(subscript)
                if matches!(subscript.slice().classify(), ast::ExprKind::Slice(_))
                    && (matches!(concrete, Type::Str | Type::Bytes)
                        || self.types.element(concrete).is_some()) =>
            {
                {
                    let receiver = self.expr_expected(subscript.value(), concrete)?;
                    let slice = subscript.slice().as_slice_expr().expect("checked slice");
                    self.slice(receiver, slice)
                }?
            }
            ast::ExprKind::Dict(dict)
                if let Some(fields) = self.types.dictionary_fields(concrete) =>
            {
                self.typed_display(dict, concrete, &fields)?
            }
            ast::ExprKind::DictComp(_) if self.types.dictionary_fields(concrete).is_some() => {
                return Err(error(
                    self.source,
                    &expression,
                    "TypedDict requires a checked dictionary display",
                ));
            }
            ast::ExprKind::ListComp(_) | ast::ExprKind::DictComp(_) | ast::ExprKind::SetComp(_) => {
                self.comprehension(expression, Some(concrete))?
            }
            ast::ExprKind::Dict(dict) if self.types.mapping(concrete).is_some() => {
                { self.dictionary(dict, self.types.mapping(concrete), declaration) }?
            }
            ast::ExprKind::Set(set) if self.types.set_element(concrete).is_some() => {
                self.set_literal(set, self.types.set_element(concrete), declaration)?
            }
            ast::ExprKind::Call(call)
                if let Some(element) = self.types.var_tuple_element(concrete)
                    && call.arguments().keywords().is_empty()
                    && let Some([source]) = call.arguments().args().as_array()
                    && matches!(source.classify(), ast::ExprKind::Generator(_))
                    && self.unshadowed_builtin(call.func(), "tuple") =>
            {
                self.collect_tuple([(source, Some(source))], Some(element))?
            }
            ast::ExprKind::Call(call)
                if self.types.element(concrete).is_some()
                    && (self.unshadowed_builtin(call.func(), "list")
                        || self.unshadowed_builtin(call.func(), "sorted")) =>
            {
                if matches!(call.func().classify(), ast::ExprKind::Name(name) if name.id() == "sorted")
                {
                    self.sorted_call(call, self.types.element(concrete))?
                } else {
                    self.list_call(call, self.types.element(concrete))?
                }
            }
            ast::ExprKind::Attribute(attr)
                if attr.attr().as_str() == "maps"
                    && let Some(dict) = self.types.element(concrete)
                    && let Some((key, value)) = self.types.mapping(dict)
                    && self.types.dict(key, value) == dict
                    && let ast::ExprKind::Call(call) = attr.value().classify()
                    && self.resolve(call.func())
                        == Some(Binding::Intrinsic(Intrinsic::ChainMap)) =>
            {
                // A typed list target supplies the dictionary shape for an
                // otherwise empty ChainMap constructor.
                let owner = self.chainmap(call, Some((key, value)))?;
                Expr {
                    ty: concrete,
                    kind: ExprKind::Builtin(Builtin::ChainMapMaps, vec![owner]),
                }
            }
            ast::ExprKind::Call(call)
                if let Some(value) = self.contextual_collection(call, concrete)? =>
            {
                value
            }
            ast::ExprKind::Call(call)
                if let Some((key, value)) = self.types.mapping(concrete)
                    && self.is_defaultdict_constructor(call.func()) =>
            {
                let list = self.types.element(value).is_some() && self.default_list_factory(call);
                let tuple = self.types.var_tuple_element(value).is_some()
                    && matches!(call.arguments().args().as_array(), Some([factory]) if self.unshadowed_builtin(factory, "tuple"))
                    && call.arguments().keywords().is_empty();
                if !list && !tuple {
                    return Err(error(
                        self.source,
                        &call,
                        "defaultdict requires a list or tuple factory matching its declared value type",
                    ));
                }
                Expr {
                    ty: self.types.default_sequence_dict(key, value),
                    kind: ExprKind::Builtin(Builtin::DefaultSequenceDict, Vec::new()),
                }
            }
            ast::ExprKind::Call(call)
                if self.types.mapping(concrete).is_some()
                    && self.unshadowed_builtin(call.func(), "dict") =>
            {
                self.dict_constructor(call, self.types.mapping(concrete))?
            }
            ast::ExprKind::Call(call)
                if matches!(concrete, Type::FrozenInts | Type::FrozenStrings)
                    && self.unshadowed_builtin(call.func(), "frozenset")
                    && call.arguments().is_empty() =>
            {
                let element = self.types.readable_set_element(concrete).unwrap();
                let source = Expr {
                    ty: self.types.list(element),
                    kind: ExprKind::List(Vec::new()),
                };
                let op = if element == Type::Int {
                    Builtin::FreezeInts
                } else {
                    Builtin::FreezeStrings
                };
                Expr {
                    ty: concrete,
                    kind: ExprKind::Builtin(op, vec![source]),
                }
            }
            ast::ExprKind::Call(call)
                if let Some(element) = self.types.set_element(concrete)
                    && self.unshadowed_builtin(call.func(), "set")
                    && call.arguments().args().is_empty()
                    && call.arguments().keywords().is_empty() =>
            {
                Expr {
                    ty: concrete,
                    kind: ExprKind::Set {
                        element,
                        values: Vec::new(),
                    },
                }
            }
            ast::ExprKind::List(list) if let Some(element) = self.types.element(concrete) => {
                if list
                    .elts()
                    .iter()
                    .any(|value| matches!(value.classify(), ast::ExprKind::Starred(_)))
                {
                    return self
                        .expanded_sequence(list.elts(), Some(element), false, &list)
                        .and_then(|value| coerce(self, value, expected, expression));
                }
                self.contextual_display(
                    concrete,
                    list.elts(),
                    std::iter::repeat(element),
                    declaration,
                    ExprKind::List,
                )?
            }
            ast::ExprKind::Tuple(tuple) if let Some(fields) = self.types.fields(concrete) => {
                if tuple
                    .elts()
                    .iter()
                    .any(|v| matches!(v.classify(), ast::ExprKind::Starred(_)))
                {
                    let value = self.expanded_tuple(tuple, Some(&fields))?;
                    return coerce(self, value, expected, expression);
                }
                if tuple.elts().len() != fields.len() {
                    return Err(error(
                        self.source,
                        &expression,
                        "tuple literal has the wrong number of fields",
                    ));
                }
                let value = self.contextual_display(
                    concrete,
                    tuple.elts(),
                    fields.into_iter(),
                    declaration,
                    ExprKind::Tuple,
                )?;
                if callables::invalid_aggregate(value.ty, self.types) {
                    self.defer_layout_error(&tuple);
                }
                value
            }
            ast::ExprKind::BinOp(binary)
                if binary.op() == ast::Operator::Add && self.types.element(concrete).is_some() =>
            {
                let left = self.sequence_operand(binary.left(), concrete)?;
                let right = self.sequence_operand(binary.right(), concrete)?;
                self.binary_expr(binary.op(), left, right, binary)?
            }
            ast::ExprKind::BinOp(binary)
                if binary.op() == ast::Operator::Mult && self.types.element(concrete).is_some() =>
            {
                let left = if matches!(binary.left().classify(), ast::ExprKind::List(_)) {
                    self.expr_expected(binary.left(), concrete)?
                } else {
                    self.expr(binary.left())?
                };
                let right = if left.ty == Type::Int {
                    self.sequence_operand(binary.right(), concrete)?
                } else {
                    self.expr_expected(binary.right(), Type::Int)?
                };
                self.binary_expr(binary.op(), left, right, expression)?
            }
            _ => self.typed_expr(expression)?,
        };
        if alternative(self, value.ty) {
            return Ok(value);
        }
        coerce(self, value, expected, expression)
    }

    fn contextual_collection(
        &mut self,
        call: ast::ExprCall<'_>,
        expected: Type,
    ) -> Result<Option<Expr>, String> {
        let Some(Binding::Intrinsic(constructor)) = self.resolve(call.func()) else {
            return Ok(None);
        };
        let value = match constructor {
            Intrinsic::ChainMap if let Type::ChainMap(id) = expected => {
                self.chainmap(call, self.types.mapping(Type::Dict(id)))?
            }
            Intrinsic::Deque if let Some(element) = self.types.deque_element(expected) => {
                self.deque_new(call, Some(element))?
            }
            Intrinsic::Counter
                if self.types.is_counter(expected) && call.arguments().is_empty() =>
            {
                Expr {
                    ty: expected,
                    kind: ExprKind::Builtin(Builtin::CounterNew, Vec::new()),
                }
            }
            Intrinsic::Counter if let Some((key, _)) = self.types.mapping(expected) => {
                self.counter(call, None, Some(key))?
            }
            Intrinsic::OrderedDict => {
                self.ordered_dict_constructor(call, self.types.mapping(expected))?
            }
            _ => return Ok(None),
        };
        Ok(Some(value))
    }

    /// Supply a physical declaration's item types to the expression that initializes it.
    fn with_declared_operand<T>(&mut self, check: impl FnOnce(&mut Self) -> T) -> T {
        let enclosing = std::mem::replace(&mut self.checking_declared_operand, true);
        let value = check(self);
        self.checking_declared_operand = enclosing;
        value
    }

    fn unreachable_storage(&self, site: &impl Ranged) -> bool {
        !self.reachable
            || self
                .graph
                .session
                .unreachable_range(self.module, site.range())
                == Some(ty_python_semantic::types::ide_support::UnreachableKind::Unconditional)
    }

    fn inferred_storage(&self, receiver: &Expr) -> Option<std::rc::Rc<assignments::Container>> {
        match self.value_source(receiver)? {
            ValueSource::Container(owner) if owner.declaration.get().is_none() => Some(owner),
            _ => None,
        }
    }

    /// A declared alias constrains the original owner for subsequent writes.
    fn declare_container(&self, value: &Expr, declaration: TypeDeclaration, site: &impl Ranged) {
        if let Some(owner) = self.inferred_storage(value)
            && !self.unreachable_storage(site)
        {
            owner.declaration.set(Some(declaration));
        }
    }

    fn container_read(&self, mut value: Expr, site: &impl Ranged) -> Result<Expr, String> {
        if matches!(
            value.ty,
            Type::ListInt | Type::List(_) | Type::Set(_) | Type::Dict(_)
        ) && let Some(ValueSource::Container(owner)) = self.value_source(&value)
            && owner.layout.get() != value.ty
            && !self.unreachable_storage(site)
        {
            self.defer_layout_error(site);
            value.ty = owner.layout.get();
        }
        Ok(value)
    }

    /// Keep context for empty displays, but let a nonempty container choose its
    /// own element types before constraining the enclosing allocation.
    fn inserted_operand(
        &mut self,
        owner: &assignments::Container,
        key: bool,
        site: ast::Expr<'_>,
        expected: Type,
    ) -> Result<Expr, String> {
        let value = if self.types.is_display_container(expected)
            && self.empty_argument_type(site).is_none()
        {
            self.expr(site)?
        } else {
            self.expr_expected_if(site, expected, |_, _| true)?
        };
        self.container_store(Some(owner), key, value, expected, &site)
    }

    /// Only the final conversion into an inferred allocation constrains storage.
    /// Track changes across aliases during inference.
    fn container_store(
        &self,
        owner: Option<&assignments::Container>,
        key: bool,
        value: Expr,
        expected: Type,
        site: &impl Ranged,
    ) -> Result<Expr, String> {
        let actual = value.ty;
        let converted = self.coerce(value, expected, site);
        let Some(owner) = owner else { return converted };
        if self.module_scope
            && let Some(inference) = self.inference
            && self.types.mapping(owner.layout.get()).is_some()
            && !self.unreachable_storage(site)
            && self
                .types
                .observe_mapping_operand(self.module, site.range(), actual)
        {
            inference.layout_changed();
        }
        if let Some(inference) = self.inference
            && let Some(module) = owner.module_list
            && self
                .types
                .observe_module_list_use(module, actual == Type::Str)
        {
            inference.layout_changed();
        }
        let empty = if key { &owner.empty_keys } else { &owner.empty };
        let first = empty.get();
        if first && !self.unreachable_storage(site) {
            empty.set(false);
        }
        if let Err(Failure::Diagnostic(error)) = &converted
            && error.exact_operand() == Some(site.range())
            && owner.declaration.get().is_none()
        {
            self.defer_layout_error(site);
            if !self.unreachable_storage(site) {
                let current = owner.layout.get();
                let item = if first {
                    actual
                } else if self.types.element(current).is_some() {
                    Type::ObjectValue
                } else {
                    Type::Unrepresented
                };
                let layout = match self.types.mapping(current) {
                    Some((_, v)) if key => self.types.dict(item, v),
                    Some((k, _)) => self.types.dict(k, item),
                    None if self.types.set_element(current).is_some() => self.types.set(item),
                    None => self.types.list(item),
                };
                owner.layout.set(layout);
            }
            return Ok(Expr {
                ty: expected,
                ..Expr::unrepresented()
            });
        }
        converted
    }

    fn contextual_display(
        &mut self,
        ty: Type,
        items: ast::NodeList<'_, ast::kind::Expr>,
        fields: impl Iterator<Item = Type>,
        declaration: Option<TypeDeclaration>,
        build: fn(Vec<Expr>) -> ExprKind,
    ) -> Result<Expr, String> {
        let coerce_item = Self::coerce_expression;
        {
            let values = items
                .iter()
                .zip(fields)
                .map(|(value, ty)| {
                    self.expr_in_context(value, ty, |_, _| false, coerce_item, declaration)
                })
                .collect::<StdResult<Vec<_>, _>>()?;
            Ok(Expr {
                ty,
                kind: build(values),
            })
        }
    }

    /// Checks both arms under their own narrowing facts, while contextual types
    /// reach literals before the branches join. Only optional promotion can
    /// widen a result; unrelated concrete storage types never share a value.
    /// A name stored in a None-only local cannot supply the present
    /// arm of a coalescing display. Do not use transient flow facts,
    /// repeated attribute reads, user equality or arbitrary dead branches.
    fn absent_list_arm<'arm>(&self, value: ast::ExprIf<'arm>) -> Option<ast::Expr<'arm>> {
        let (value_test, present) =
            narrowing::none_identity(value.test().as_compare_expr()?, true)?;
        let name = value_test.as_name_expr()?.id();
        let (same, empty) = if present {
            (&value.body(), &value.orelse())
        } else {
            (&value.orelse(), &value.body())
        };
        let &slot = self.names.get(name)?;
        (!self.module_scope
            && !self.comprehension_targets.contains(name)
            && self.locals[slot] == Type::None
            && same.as_name_expr()?.id() == name
            && matches!(empty.classify(), ast::ExprKind::List(items) if items.elts().is_empty()))
        .then_some(*empty)
    }

    fn conditional(
        &mut self,
        value: ast::ExprIf<'_>,
        expected: Option<Type>,
        declaration: Option<TypeDeclaration>,
    ) -> Result<Expr, String> {
        fn empty_display(checker: &Checker<'_>, arm: ast::Expr<'_>) -> bool {
            matches!(arm.classify(), ast::ExprKind::Dict(d) if d.items().is_empty())
                || matches!(arm.classify(), ast::ExprKind::List(l) if l.elts().is_empty())
                || matches!(arm.classify(), ast::ExprKind::Call(c) if c.arguments().args().is_empty()
                    && c.arguments().keywords().is_empty()
                    && checker.unshadowed_builtin(c.func(), "set"))
        }
        if let Some(empty) = self.absent_list_arm(value) {
            // Still evaluate the condition, including any unbound-local check.
            let test = self.condition(value.test())?;
            let display = match expected {
                Some(ty) => self.expr_expected_from(empty, ty, declaration)?,
                None => self.expr(empty)?,
            };
            return Ok(Expr::scope(
                vec![Statement::Expr(test)],
                display,
                Vec::new(),
            ));
        }
        let expected = expected.or_else(|| self.conditional_constructor(value));
        // An empty display obtains its invariant element type from its sibling
        // when no surrounding annotation supplied one.
        let mut sibling = None;
        self.conditional_with(
            value,
            expected.is_none() && empty_display(self, value.body()),
            |checker, arm| {
                let context =
                    expected.or_else(|| empty_display(checker, arm).then_some(sibling).flatten());
                let checked = if let Some(ty) = context {
                    checker.expr_expected_from(arm, ty, declaration)?
                } else {
                    checker.expr(arm)?
                };
                sibling = Some(checked.ty);
                Ok(checked)
            },
        )
    }

    /// Checks branch-local facts once for value, contextual, and truth consumers.
    fn conditional_with(
        &mut self,
        value: ast::ExprIf<'_>,
        reversed: bool,
        mut check: impl FnMut(&mut Self, ast::Expr<'_>) -> Result<Expr, String>,
    ) -> Result<Expr, String> {
        if self.graph.reachable_only()
            && let Some(taken) = crate::modules::version_prefix(value.test(), |v| self.resolve(v))
        {
            return check(self, if taken { value.body() } else { value.orelse() });
        }
        let test = self.condition(value.test())?;
        let mut facts = assignments::Flow::read(self);
        let mut arm = |checker: &mut Self, truth: bool| {
            checker.apply_facts(value.test(), truth);
            let expression = if truth {
                &value.body()
            } else {
                &value.orelse()
            };
            let guards = checker.present_fields.len();
            checker.enter_namespace_guards(value.test(), truth, Default::default());
            if checker.present_fields.len() > guards
                && !narrowing::expression_assignments(*expression).is_empty()
            {
                checker.present_fields.truncate(guards);
            }
            checker.guard_field_read(
                *expression,
                records::present_field(checker.types, &test, truth),
            );
            if let Some(proof) = checker.projected_field(&test, truth, *expression) {
                checker.present_fields.push(proof);
            }
            let result = checker
                .with_present_global(module_values::present_global(&test, truth), |cx| {
                    check(cx, *expression)
                });
            checker.present_fields.truncate(guards);
            result
        };
        let first = arm(self, !reversed)?;
        facts.switch_arm(self);
        let second = arm(self, reversed)?;
        facts.join(self);
        let (yes, no) = if reversed {
            (second, first)
        } else {
            (first, second)
        };
        // Two arms already checked against the same declared union have a
        // common layout, even when we would not infer that union from
        // scratch. Try the original narrower values first. In particular
        // equal payloads should not acquire optional or union storage.
        let checked_union = (yes.ty == no.ty
            && matches!(self.types.payload(yes.ty).unwrap_or(yes.ty), Type::Union(_)))
        .then_some(yes.ty);
        let yes = assignments::unpromoted(yes);
        let no = assignments::unpromoted(no);
        // An existing erased data arm can hold a sealed Enum singleton.
        // Keep that exact storage and let the ordinary coercion below
        // box its nominal identity, including in a data/provider union.
        let holds_enum =
            |ty: Type| ty == Type::ObjectValue || self.types.value_callback(ty).is_some();
        let ty = match (yes.ty, no.ty) {
            (ty, Type::Enum(_)) | (Type::Enum(_), ty) if holds_enum(ty) => ty,
            _ => self
                .types
                .join_results(yes.ty, no.ty)
                .or(checked_union)
                .ok_or_else(|| self.unsupported_builtin("conditional result storage", &value))?,
        };
        let yes = self.coerce(yes, ty, &value.body())?;
        let no = self.coerce(no, ty, &value.orelse())?;
        Ok(Expr {
            ty,
            kind: ExprKind::Conditional(Box::new(test), Box::new(yes), Box::new(no)),
        })
    }

    fn apply_facts(&mut self, test: ast::Expr<'_>, truth: bool) {
        self.apply_clause_facts(test, truth, None);
    }

    fn apply_clause_facts(
        &mut self,
        test: ast::Expr<'_>,
        truth: bool,
        incoming: Option<unions::BoolCases>,
    ) -> Option<unions::BoolCases> {
        let branch = narrowing::Branch {
            truth,
            stable_selections: &self.stable_selections,
            is_builtin_bool: &|func| self.unshadowed_builtin(func, "bool"),
        };
        let always_truthy = |name: &str| {
            self.names.get(name).is_some_and(|&slot| {
                self.types
                    .payload(self.locals[slot])
                    .is_some_and(|payload| self.known_truth(payload) == Some(true))
            })
        };
        let facts = narrowing::facts(test, branch, &always_truthy);
        for name in narrowing::guaranteed_assignments(test, Some(branch)) {
            if let Some(&slot) = self.names.get(&name) {
                self.assigned.insert(slot);
            }
        }
        for (name, present) in facts {
            if let Some(&slot) = self.names.get(&name)
                && let Some(payload) = self.types.payload(self.locals[slot])
            {
                let current = self
                    .narrowed
                    .get(&slot)
                    .copied()
                    .unwrap_or(self.locals[slot]);
                let narrowed = if !present {
                    Type::None
                } else if current == Type::None {
                    payload
                } else {
                    self.types.payload(current).unwrap_or(current)
                };
                self.narrowed.insert_mut(slot, narrowed);
            }
        }
        self.apply_instance_facts(test, truth);
        self.apply_literal_fact(test, truth);
        self.restrict_singletons(test, truth, incoming)
    }

    /// Captures the receiver before ordered bounds. Nullable integer operands
    /// preserve omitted bounds without allocating a general slice object.
    fn slice(&mut self, receiver: Expr, slice: ast::ExprSlice<'_>) -> Result<Expr, String> {
        if let Some(fields) = self.types.fields(receiver.ty) {
            return self.fixed_tuple_slice(receiver, &fields, slice);
        }
        if self.types.is_text_bytes_union(receiver.ty) {
            // Evaluate receiver and all three bounds before choosing the
            // layout. A bound may rebind the source or raise an exception.
            let mut scope = calls::ArgumentScope::default();
            let source = scope.hold(self, receiver);
            let mut bounds = Vec::new();
            self.push_slice_bounds(&mut bounds, slice_bounds(slice))?;
            for value in &mut bounds {
                *value = scope.hold(self, std::mem::replace(value, Expr::none()));
            }
            let result = self
                .map_protocol_arms(&source, &slice, "slice", |checker, arm| {
                    let mut args = Vec::with_capacity(4);
                    let ty = arm.ty;
                    args.push(arm);
                    args.extend_from_slice(&bounds);
                    let value = Expr {
                        ty,
                        kind: ExprKind::Builtin(Builtin::Slice, args),
                    };
                    checker.coerce(value, source.ty, &slice)
                })?
                .expect("a text and bytes union has two concrete layouts");
            return Ok(scope.finish(result));
        }
        if !matches!(
            receiver.ty,
            Type::Str
                | Type::Bytes
                | Type::ByteArray
                | Type::JsonRoot
                | Type::JsonValue
                | Type::VarTuple(_)
        ) && self.types.element(receiver.ty).is_none()
        {
            return Err(error(
                self.source,
                &slice,
                "slicing requires a concrete list, tuple, string, or bytes",
            ));
        }
        let ty = self.types.sequence_layout(receiver.ty);
        let mut args = vec![receiver];
        // A full slice of a general list has only one source operand. The fixed
        // ABI supplies its omitted bounds when the receiver is emitted.
        let bounds = slice_bounds(slice);
        if matches!(ty, Type::List(_)) && bounds.iter().all(Option::is_none) {
            let value = Expr {
                ty,
                kind: ExprKind::Builtin(Builtin::Slice, args),
            };
            return Ok(value);
        }
        self.push_slice_bounds(&mut args, bounds)?;
        Ok(Expr {
            ty,
            kind: ExprKind::Builtin(Builtin::Slice, args),
        })
    }

    fn slice_index(
        &mut self,
        mut value: Expr,
        index_type: Type,
        at: ast::Expr<'_>,
    ) -> Result<Expr, String> {
        // Python accepts bool through __index__. Keep the original
        // expression (it can have effects) and convert its value once.
        if value.ty.is_bool() {
            value = self.coerce(value, Type::Bool, &at)?;
        }
        self.coerce(self.integer_value(value), index_type, &at)
    }

    fn push_slice_bounds(
        &mut self,
        args: &mut Vec<Expr>,
        bounds: [Option<ast::Expr<'_>>; 3],
    ) -> Result<(), String> {
        let index_type = self.types.optional(Type::Int);
        for bound in bounds {
            args.push(if let Some(bound) = bound {
                let value = self.expr_expected_if(bound, index_type, |checker, ty| {
                    let ty = checker.types.payload(ty).unwrap_or(ty);
                    ty.is_bool() || checker.types.is_bool_or_int(ty)
                })?;
                if value.ty == index_type {
                    value
                } else if self.types.payload(value.ty).is_some() {
                    self.map_protocol_arms(&value, &bound, "slice bound", |checker, arm| {
                        checker.slice_index(arm, index_type, bound)
                    })?
                    .expect("a nullable slice bound has two arms")
                } else {
                    self.slice_index(value, index_type, bound)?
                }
            } else {
                Expr::absent(index_type)
            });
        }
        Ok(())
    }

    /// Loop backedges can observe stores from a previous iteration.
    fn invalidate_loop_facts(
        &mut self,
        body: ast::Suite<'_>,
        source: Option<(&pipelines::Prepared, ast::Expr<'_>)>,
    ) -> Result<(), String> {
        let may_delete = narrowing::visit_assignments(body, &mut |name, in_place| {
            if let Some(slot) = self.names.get(name) {
                self.narrowed.remove_mut(slot);
                // Exact list += retains the allocation on every backedge.
                if in_place == Some(ast::Operator::Add)
                    && self.types.element(self.locals[*slot]).is_some()
                {
                    return;
                }
                self.assigned
                    .set_type_source(*slot, self.declared_slots.get(slot).copied());
            }
        });
        if !may_delete {
            return Ok(());
        }
        for name in narrowing::deleted_names(body) {
            if let Some(slot) = self.names.get(&name) {
                if let Some((input, node)) = source
                    && input.reads_on_pull(*slot)
                {
                    return Err(error(
                        self.source,
                        &node,
                        &format!("iterator may read '{name}' after the loop body deletes it"),
                    ));
                }
                self.assigned.remove(slot);
            }
        }
        Ok(())
    }

    fn bind_declared_type(&mut self, slot: usize, declaration: TypeDeclaration) {
        self.declared_slots.insert(slot, declaration);
        self.assigned.set_type_source(slot, Some(declaration));
    }

    fn value_source(&self, value: &Expr) -> Option<ValueSource> {
        match &value.kind {
            ExprKind::Local(slot) => self.assigned.value_source(*slot),
            ExprKind::Call(id, _) if value.ty == Type::JsonObject => {
                let origin = *self.inference?.map_returns.get(id)?;
                Some(ValueSource::MapOrigins([origin].into()))
            }
            ExprKind::Field(owner, index)
                if self.inference.is_some() && value.ty == Type::JsonObject =>
            {
                let origin = self.map_field_source(owner.ty, *index)?;
                Some(ValueSource::MapOrigins([origin].into()))
            }
            ExprKind::Conditional(_, yes, no)
                if self.inference.is_some() && value.ty == Type::JsonObject =>
            {
                let mut origins = self.map_origins(yes);
                for site in self.map_origins(no) {
                    if !origins.contains(&site) {
                        origins.push(site);
                    }
                }
                (!origins.is_empty()).then(|| ValueSource::MapOrigins(origins.into()))
            }
            ExprKind::Builtin(Builtin::StaticFunction(id), _) => Some(ValueSource::Function(*id)),
            ExprKind::Call(id, _)
                if self.types.element(value.ty).is_some()
                    && self
                        .inference
                        .is_some_and(|inference| inference.inferred_return(*id)) =>
            {
                Some(ValueSource::InferredListReturn(*id))
            }
            ExprKind::Bind(_, inner) | ExprKind::Present(inner) | ExprKind::Unwrap(inner) => {
                self.value_source(inner)
            }
            ExprKind::Scope { body, value, .. } if body.is_empty() => self.value_source(value),
            ExprKind::Conditional(_, yes, no) => {
                let source = self.value_source(yes)?;
                (self.value_source(no).as_ref() == Some(&source)).then_some(source)
            }
            _ => self.globals.value_origin(value),
        }
    }

    /// A checked mutator or an escaping alias can write elements outside
    /// the observed appends. Keep the original layout for that allocation.
    fn keep_module_list_layout(&self, value: &Expr) {
        if let Some(inference) = self.inference
            && matches!(value.ty, Type::List(_))
            && let Some(ValueSource::Container(owner)) = self.value_source(value)
            && let Some(module_list) = owner.module_list
            && self.types.observe_module_list_use(module_list, false)
        {
            inference.layout_changed();
        }
    }

    fn value_declaration(&self, value: &Expr) -> Option<TypeDeclaration> {
        match self.value_source(value)? {
            ValueSource::Declaration(declaration)
            | ValueSource::CoroutineCallback(declaration, _) => Some(declaration),
            ValueSource::Container(owner) => owner.declaration.get(),
            ValueSource::CapturedArgument(_, declaration) => declaration,
            ValueSource::BuiltinLen
            | ValueSource::LiteralStrings(_)
            | ValueSource::InferredListReturn(_)
            | ValueSource::InferredListParameter { .. }
            | ValueSource::OmittedNone
            | ValueSource::NoneDefault { .. }
            | ValueSource::Function(_)
            | ValueSource::MapOrigins(_)
            | ValueSource::ReboundMethod => None,
        }
    }

    fn assigned_value(&mut self, slot: usize, value: &Expr) {
        let source = self
            .declared_slots
            .get(&slot)
            .copied()
            .map(|declaration| {
                if self.types.has_cold_callback_abi(value.ty)
                    && let Some(target) = value.unbound_function()
                {
                    ValueSource::CoroutineCallback(declaration, target)
                } else if matches!(value.ty, Type::Callable(_))
                    && let Some(ValueSource::CapturedArgument(error, _)) = self.value_source(value)
                {
                    ValueSource::CapturedArgument(error, Some(declaration))
                } else {
                    ValueSource::Declaration(declaration)
                }
            })
            .or_else(|| self.value_source(value));
        let source = source
            .or_else(|| ValueSource::allocation(value))
            .or_else(|| {
                if let ExprKind::Str(text) = &value.kind
                    && value.ty == Type::Str
                    && text.len() <= 65536
                {
                    return Some(ValueSource::LiteralStrings(
                        self.types.string_literal(vec![text.clone()]),
                    ));
                }
                None
            });
        self.assigned.set_value_source(slot, source);
        self.regex_locals.remove(&slot);
        self.regex_fields.remove(&slot);
        self.assigned.insert(slot);
        self.narrowed.remove_mut(&slot);
        if let Some(payload) = self.types.payload(self.locals[slot]) {
            match value.kind {
                ExprKind::Present(_) => {
                    self.narrowed.insert_mut(slot, payload);
                }
                ExprKind::Absent(_) => {
                    self.narrowed.insert_mut(slot, Type::None);
                }
                _ => {}
            }
        }
        let value = match &value.kind {
            ExprKind::Present(value) => value.as_ref(),
            _ => value,
        };
        if let ExprKind::Builtin(Builtin::RecordView, args) = &value.kind
            && ((self.locals[slot] == documents::ANY
                && matches!(args[0].ty, documents::LIST | documents::MAP))
                || (value.ty == Type::BinaryIO && args[0].ty == Type::BytesIO)
                || (value.ty == Type::Calendar(ir::CalendarType::Date)
                    && args[0].ty == Type::Calendar(ir::CalendarType::DateTime))
                || self
                    .types
                    .partial_function(args[0].ty)
                    .is_some_and(|p| p.callable == self.locals[slot])
                || self.types.method_signature(args[0].ty) == Some(self.locals[slot]))
        {
            self.narrowed.insert_mut(slot, args[0].ty);
        }
        // Widening a closed union for local storage preserves the exact
        // subset produced by the RHS. Both branches must retain the same
        // proof to keep it past a join.
        if let ExprKind::Builtin(Builtin::UnionProject | Builtin::RecordView, args) = &value.kind
            && let [source] = args.as_slice()
            && let Some(members) = self.types.members(source.ty)
            && let Some(storage) = self.types.members(value.ty)
            && members.len() < storage.len()
            && members.iter().all(|arm| storage.contains(arm))
        {
            self.narrowed.insert_mut(slot, source.ty);
        }
        if let ExprKind::Builtin(Builtin::UnionInject, args) = &value.kind
            && (self.types.element(args[0].ty) == Some(Type::Str)
                // The stored tag identifies the original function.
                // As for every other union arm, a later write drops
                // this fact and control-flow joins intersect it.
                || (matches!(args[0].ty, Type::FunctionValue | Type::Callable(_))
                    && self.types.members(self.types.payload(value.ty).unwrap_or(value.ty))
                        .is_some_and(|members| members.contains(&args[0].ty)))
                || matches!(
                    args[0].ty,
                    Type::Str | Type::Bytes | Type::ByteArray | Type::Float | Type::Path
                )
                || args[0].ty == Type::Int && value.ty == self.types.string_or_int())
        {
            self.narrowed.insert_mut(slot, args[0].ty);
        }
    }

    /// Dictionary storage has one exact key/value pair of types, even when empty.
    fn dictionary(
        &mut self,
        dict: ast::ExprDict<'_>,
        expected: Option<(Type, Type)>,
        declaration: Option<TypeDeclaration>,
    ) -> Result<Expr, String> {
        if self.json_rows.contains(&dict.range()) {
            return self.json_row(dict);
        }
        if dict.items().iter().any(|item| item.key.is_none()) {
            return self.expanded_dictionary(dict, expected);
        }
        let mut types = expected.or_else(|| {
            if documents::mixed_scalar_fields(self, dict) {
                return Some((Type::Str, documents::SCALAR));
            }
            self.graph
                .empty_keywords
                .contains(self.module, &dict)
                .then_some((Type::Str, Type::None))
        });
        let mut inferred = None;
        let mut entries = Vec::with_capacity(dict.items().len());
        for item in dict.items() {
            let key = item
                .key
                .as_ref()
                .ok_or_else(|| error(self.source, &dict, "dictionary expansion is unsupported"))?;
            let (key, value) = if let Some(owner) = &inferred {
                let (k, v) = types.unwrap();
                (
                    self.inserted_operand(owner, true, *key, k)?,
                    self.inserted_operand(owner, false, item.value, v)?,
                )
            } else if let Some((key_type, value_type)) = types {
                let index = self.expr_expected_from(*key, key_type, declaration)?;
                self.check_boxed_mapping_key(&index, key)?;
                (
                    index,
                    self.expr_expected_from(item.value, value_type, declaration)?,
                )
            } else {
                let key_value = self.expr(*key)?;
                if !self.types.table_key(key_value.ty) {
                    if key_value.ty == Type::Unrepresented {
                        return Err(self.unsupported_builtin("dictionary key hashing", key));
                    }
                    if matches!(
                        key_value.ty,
                        Type::Class(_) | Type::Bool | Type::Float | Type::None
                    ) {
                        return Err(self.unsupported_builtin("dictionary key hashing", key));
                    }
                    return Err(error(
                        self.source,
                        key,
                        "dictionary keys must be int, str, bytes, Path, or immutable scalar tuples",
                    ));
                }
                let value = Self::inferred_stream(self.expr(item.value)?);
                types = Some((key_value.ty, value.ty));
                inferred = Some(assignments::Container::new(
                    self.types.dict(key_value.ty, value.ty),
                    false,
                ));
                (key_value, value)
            };
            entries.push(ir::DictEntry {
                key: Some(key),
                value,
            });
        }
        // As with [], an untyped empty display starts with a provisional integer layout.
        let (key, value) = types.unwrap_or((Type::Int, Type::Int));
        Ok(Expr {
            ty: inferred.map_or_else(|| self.types.dict(key, value), |owner| owner.layout.get()),
            kind: ExprKind::Dict(entries),
        })
    }

    /// Exact scalar elements keep hashing and equality free of user callbacks.
    fn set_literal(
        &mut self,
        set: ast::ExprSet<'_>,
        expected: Option<Type>,
        declaration: Option<TypeDeclaration>,
    ) -> Result<Expr, String> {
        if set
            .elts()
            .iter()
            .any(|value| matches!(value.classify(), ast::ExprKind::Starred(_)))
        {
            return self.expanded_sequence(set.elts(), expected, true, &set);
        }
        let mut element = expected;
        let mut inferred = None;
        let mut values = Vec::with_capacity(set.elts().len());
        // A None entry alone cannot choose the layout of the other keys.
        // Check every operand in source order before inserting any coercions.
        // The container is fresh, so no earlier alias or call ABI can change.
        if expected.is_none() && set.elts().iter().any(ast::Expr::is_none_literal_expr) {
            let mut key = Type::None;
            for site in set.elts() {
                let value = self.expr(site)?;
                key = self
                    .types
                    .join(key, value.ty)
                    .ok_or_else(|| error(self.source, &site, "incompatible set element types"))?;
                values.push(value);
            }
            if !self.types.table_key(key) {
                return Err(error(
                    self.source,
                    &set,
                    "set elements with None require int, str, or bytes keys",
                ));
            }
            let values = values
                .into_iter()
                .zip(set.elts())
                .map(|(value, site)| self.coerce(value, key, &site))
                .collect::<Result<Vec<_>, _>>()?;
            return Ok(Expr {
                ty: self.types.set(key),
                kind: ExprKind::Set {
                    element: key,
                    values,
                },
            });
        }
        for value in set.elts() {
            let checked = if let Some(owner) = &inferred {
                self.inserted_operand(owner, false, value, element.unwrap())?
            } else if let Some(element) = element {
                self.expr_expected_from(value, element, declaration)?
            } else {
                self.expr(value)?
            };
            if !self.types.table_key(checked.ty) {
                return Err(error(
                    self.source,
                    &value,
                    "set elements must be int, str, bytes, Path, or immutable scalar tuples",
                ));
            }
            if element.is_none() {
                inferred = Some(assignments::Container::new(
                    self.types.set(checked.ty),
                    false,
                ));
            }
            element = Some(checked.ty);
            values.push(checked);
        }
        let element = element.ok_or_else(|| {
            error(
                self.source,
                &set,
                "an empty set requires a concrete set[T] context",
            )
        })?;
        Ok(Expr {
            ty: inferred.map_or_else(|| self.types.set(element), |owner| owner.layout.get()),
            kind: ExprKind::Set { element, values },
        })
    }

    /// Raise a statically known range binding error after evaluating its operands.
    fn range_argument_error(
        &mut self,
        call: ast::ExprCall<'_>,
        returns: Type,
    ) -> Result<Option<Expr>, String> {
        if calls::has_unpacking(call) {
            return Ok(None);
        }
        let Some(message) = imre_ast::range_constructor_error(
            call.arguments().args().len(),
            !call.arguments().keywords().is_empty(),
        ) else {
            return Ok(None);
        };
        self.graph.checked_overload(self.module, call.range());
        self.positional_argument_error(
            call,
            &["start", "stop", "step"],
            returns,
            unpacking::string(message),
        )
        .map(Some)
    }

    /// Checks an iterable in its current lexical scope, before target binding.
    fn iteration_input(
        &mut self,
        expression: ast::Expr<'_>,
        split_needle: Option<&str>,
        pull: bool,
    ) -> Result<Iteration, String> {
        if pull {
            if !self.asynchronous {
                return Err(error(
                    self.source,
                    &expression,
                    "asynchronous iteration outside an async function",
                ));
            }
            {
                return Err(self.classified_error(
                    Kind::UnsupportedRepresentation,
                    &expression,
                    "asynchronous iteration requires a suspended frame",
                ));
            }
        }

        if let Some(input) = self.pipeline_input(expression, None, split_needle, None)? {
            return Ok(input);
        }
        if let ast::ExprKind::Call(call) = expression.classify()
            && self.unshadowed_builtin(call.func(), "range")
        {
            if let Some(failure) = self.range_argument_error(call, Type::Int)? {
                return Ok(Iteration::Range(vec![failure]));
            }
            if !call.arguments().keywords().is_empty()
                || !(1..=3).contains(&call.arguments().args().len())
            {
                return Err(error(
                    self.source,
                    &expression,
                    "range requires one to three positional integer arguments",
                ));
            }
            let args = call
                .arguments()
                .args()
                .iter()
                .map(|argument| self.expr_expected(argument, Type::Int))
                .collect::<StdResult<Vec<_>, _>>()?;
            return Ok(Iteration::Range(args));
        }
        self.iteration_source(expression)
    }

    /// Prepare cursors and generators for pulling while preserving concrete container iteration.
    fn iteration_value(
        &mut self,
        iterable: Expr,
        items: bool,
        node: &impl Ranged,
    ) -> Result<Iteration, String> {
        if iterable.ty == Type::Unrepresented {
            return Err(self.unsupported_builtin("iteration over an unknown type", node));
        }
        if let Some(element) = self.types.cursor_element(iterable.ty) {
            return Ok(Iteration::Prepared(self.prepare_cursor(iterable, element)));
        }
        if let Some(prepared) = self.record_iteration(&iterable, node)? {
            return Ok(Iteration::Prepared(prepared));
        }
        let iterable = read_only_mappings::iteration_owner(iterable);
        Ok(Iteration::Container { iterable, items })
    }

    /// Keeps the original container rooted and owns each item before user code runs.
    fn iteration(
        &mut self,
        loop_: ast::StmtFor<'_>,
        emit: bool,
    ) -> Result<statements::Block, String> {
        let mut index = None;
        let mut target = loop_.target();
        let mut item_strings = None;
        let input = if loop_.is_async() {
            self.iteration_input(loop_.iter(), None, true)?
        } else if let Some(snapshot) = self.namespace_iteration(loop_)? {
            snapshot
        } else if let ast::ExprKind::Call(call) = loop_.iter().classify()
            && self.resolve(call.func()) == Some(Binding::Intrinsic(Intrinsic::GroupBy))
        {
            return self.groupby_iteration(loop_, call);
        } else if !self.graph.plain_native
            && let ast::ExprKind::Name(source) = loop_.iter().classify()
            && let Some(&slot) = self.names.get(source.id())
            && self.locals[slot] == Type::Range
            && let ast::ExprKind::Name(name) = target.classify()
            && self
                .names
                .get(name.id())
                .is_none_or(|&id| self.locals[id] == Type::Int)
        {
            // Only a direct local can be read three times without evaluating
            // the iterable again. The counted loop snapshots all three fields
            // before the body, including when the body rebinds the range.
            let value = self.expr(loop_.iter())?;
            if matches!(value.kind, ExprKind::Local(id) if id == slot) {
                Iteration::Range((0..3).map(|i| self.range_field(slot, i)).collect())
            } else {
                self.iteration_value(value, false, &loop_.iter())?
            }
        } else if !self.graph.plain_native
            && let Some(fields) = self.prepared_split_iteration(loop_.iter())?
        {
            fields
        } else if let Some(items) = self.environ_items_loop(loop_.iter())? {
            items
        } else if !self.graph.plain_native
            && let Some((counter, item, iterable)) = self.unpacked_list_enumeration(loop_)?
        {
            index = Some(counter);
            target = item;
            Iteration::Container {
                iterable,
                items: false,
            }
        } else {
            let input = self.iteration_input(loop_.iter(), self.split_guard(loop_), false)?;
            item_strings = self.line_domain(&input);
            self.fuse_split(input)
        };
        let mut input = match input {
            Iteration::Container {
                iterable,
                items: false,
            } if let Some([ast::StmtKind::If(guard)]) = loop_
                .body()
                .as_array()
                .map(|nodes| nodes.map(|node| node.classify()))
                && guard.elif_else_clauses().is_empty()
                && matches!(
                    guard
                        .body()
                        .as_array()
                        .map(|nodes| nodes.map(|node| node.classify())),
                    Some([ast::StmtKind::Return(_)])
                )
                && let ast::ExprKind::Name(target) = loop_.target().classify()
                && !self.names.contains_key(target.id())
                && let Some(fields) = self.types.fields(iterable.ty)
                && fields.len() <= 8
                && fields.windows(2).any(|pair| pair[0] != pair[1]) =>
            {
                return self.tuple_search(loop_, target, iterable, &fields, emit);
            }
            input => input,
        };
        let item_layout = self.finditer_layout(&input, loop_);
        if let Iteration::Container {
            iterable,
            items: false,
        } = &mut input
            && let ExprKind::List(values) | ExprKind::Tuple(values) = &iterable.kind
            && (1..=8).contains(&values.len())
            && let Some(strings) = values
                .iter()
                .map(|value| match &value.kind {
                    ExprKind::Str(text) => Some(text.clone()),
                    _ => None,
                })
                .collect::<Option<Vec<_>>>()
        {
            item_strings = Some(self.types.string_literal(strings));
            if !self.graph.plain_native
                && let ExprKind::List(values) = &mut iterable.kind
            {
                // A fresh list of string literals can use the same tuple iteration.
                iterable.ty = self.types.tuple(vec![Type::Str; values.len()]);
                iterable.kind = ExprKind::Tuple(std::mem::take(values));
            }
        }
        // Only the function's own statements retain a cursor until its calling convention is chosen.
        let written = None::<TextRange>;
        let integer_rows = if !self.graph.plain_native && index.is_none() {
            literals::IntegerRows::from_input(target, &input)
        } else {
            None
        };
        let dynamic = matches!(&input, Iteration::Container { iterable, items: false }
            if iterable.ty == Type::ObjectValue);
        if written.is_none()
            && integer_rows.is_none()
            && index.is_none()
            && (dynamic
                || matches!(&input, Iteration::Container { iterable, items: false }
            if matches!(iterable.ty, Type::Tuple(_)) || self.consumes_list(iterable.ty, loop_.iter().range())))
        {
            input = Iteration::Prepared(self.prepare_iteration(input, &loop_.iter(), false)?);
            if dynamic {
                // Only the operand with a checked native iter() acquisition.
                self.graph
                    .checked_dynamic_iteration(self.module, loop_.iter().range());
            }
        }
        self.invalidate_loop_facts(
            loop_.body(),
            match &input {
                Iteration::Prepared(input) => Some((input, loop_.iter())),
                _ => None,
            },
        )?;
        for name in narrowing::expression_assignments(loop_.target()) {
            if let Some(slot) = self.names.get(&name) {
                self.narrowed.remove_mut(slot);
            }
        }
        if let Some(rows) = integer_rows {
            return self.integer_row_loop(loop_, rows, emit);
        }
        let bound_flag = self.module_loop_flag(loop_).or_else(|| {
            let name = loop_.target().as_name_expr()?.id();
            self.bound_flags.get(name).copied()
        });
        self.lower_iteration_after(
            (target, index),
            input,
            loop_.orelse(),
            Vec::new(),
            written,
            |checker, body| {
                if let Some(flag) = bound_flag {
                    body.push(Statement::Assign(flag, Expr::boolean(true)));
                }
                if let Some(domain) = item_strings
                    && let Some(name) = loop_.target().as_name_expr()
                    && let Some(&slot) = checker.names.get(name.id())
                    && checker.locals[slot] == Type::Str
                    && checker.assigned.value_source(slot).is_none()
                {
                    checker
                        .assigned
                        .set_value_source(slot, Some(ValueSource::LiteralStrings(domain)));
                }
                let keep = emit && !checker.discarded_function_body();
                let depth = checker.regex_guards.len();
                if let Some(layout) = item_layout
                    && let Some(name) = target.as_name_expr()
                    && let Some(&slot) = checker.names.get(name.id())
                {
                    checker.regex_guards.push((slot, layout));
                }
                checker.lower_block(loop_.body(), keep.then_some(body))?;
                checker.regex_guards.truncate(depth);
                Ok(keep && !checker.discarded_function_body())
            },
        )
    }

    /// A guarded return can inspect each fixed tuple field at its own static type.
    /// Capture the entire tuple first, including effects from its later fields.
    fn tuple_search(
        &mut self,
        loop_: ast::StmtFor<'_>,
        target: ast::ExprName<'_>,
        iterable: Expr,
        fields: &[Type],
        emit: bool,
    ) -> Result<(Vec<Statement>, bool), String> {
        let captured = self.hidden(iterable.ty);
        let mut scope = emit.then(|| (vec![Statement::Assign(captured, iterable)], vec![captured]));
        for (index, &ty) in fields.iter().enumerate() {
            let slot = self.declare(target.id(), ty, &target)?;
            self.assigned.insert(slot);
            let output = scope.as_mut().map(|(body, _)| {
                body.push(Statement::Assign(
                    slot,
                    Expr {
                        ty,
                        kind: ExprKind::Field(Box::new(self.local(captured)), index),
                    },
                ));
                if let Some(&flag) = self.bound_flags.get(target.id()) {
                    body.push(Statement::Assign(flag, Expr::boolean(true)));
                }
                body
            });
            self.lower_block(loop_.body(), output)?;
            if index + 1 < fields.len() {
                if let Some((body, clear)) = &mut scope {
                    body.push(Statement::Clear(slot));
                    clear.push(slot);
                }
                self.names.remove(target.id());
                self.assigned.remove(&slot);
                self.narrowed.remove_mut(&slot);
            }
        }
        let mut result = scope.map(|(body, clear)| vec![Statement::Scope { body, clear }]);
        let falls = self.lower_block(loop_.orelse(), result.as_mut())?;
        Ok((result.unwrap_or_default(), falls))
    }

    /// An unpacked enumerate over a known list needs only its live cursor.
    /// Keep the pipeline for escaping tuples, nested iterators and complex targets.
    fn unpacked_list_enumeration<'s>(
        &mut self,
        loop_: ast::StmtFor<'s>,
    ) -> Result<Option<(ast::Expr<'s>, ast::Expr<'s>, Expr)>, String> {
        let Some(
            [
                index @ ast::ExprKind::Name(_),
                item @ ast::ExprKind::Name(_),
            ],
        ) = pattern_elements(loop_.target()).and_then(imre_ast::expr_pair)
        else {
            return Ok(None);
        };
        let ast::ExprKind::Call(call) = loop_.iter().classify() else {
            return Ok(None);
        };
        let Some([source @ ast::ExprKind::Name(name)]) = call
            .arguments()
            .args()
            .as_array()
            .map(|nodes| nodes.map(|node| node.classify()))
        else {
            return Ok(None);
        };
        if !self.unshadowed_builtin(call.func(), "enumerate")
            || !call.arguments().keywords().is_empty()
        {
            return Ok(None);
        }
        let Some(&slot) = self.names.get(name.id()) else {
            return Ok(None);
        };
        let ty = self
            .narrowed
            .get(&slot)
            .copied()
            .unwrap_or(self.locals[slot]);
        if self.types.element(ty).is_none() {
            return Ok(None);
        }
        Ok(Some((index.view(), item.view(), self.expr(source.view())?)))
    }

    /// A consumer can evaluate its remaining arguments after acquiring an
    /// iterator, preserving `sum(map(int, values), start())` mutation checks.
    /// Supplying extra statements requires already validated range arguments.
    /// The callback returns whether its checked body needs an executable loop.
    fn lower_iteration_after(
        &mut self,
        (target, index): (ast::Expr<'_>, Option<ast::Expr<'_>>),
        input: Iteration,
        orelse: ast::Suite<'_>,
        before_iteration: Vec<Statement>,
        written: Option<TextRange>,
        lower_body: impl FnOnce(&mut Self, &mut Vec<Statement>) -> Result<bool, String>,
    ) -> Result<(Vec<Statement>, bool), String> {
        if let Iteration::Prepared(input) = input {
            return self.lower_prepared_iteration(
                target,
                input,
                orelse,
                before_iteration,
                lower_body,
            );
        }
        if let Iteration::Range(args) = input {
            let ast::ExprKind::Name(name) = target.classify() else {
                return Err(error(self.source, &target, "range target must be a name"));
            };
            // The counter writes directly to an integer slot, bypassing assign.
            let target = self
                .declare(name.id(), Type::Int, &target)
                .map_err(|failure| {
                    if self.inferred_store_conflict(target, &target, &failure) {
                        self.unsupported_builtin("iteration target", &target)
                    } else {
                        failure
                    }
                })?;
            self.narrowed.remove_mut(&target);
            let facts = self.narrowed.clone();
            let before = self.assigned.clone();
            self.assigned.insert(target);
            self.loop_breaks.push(None);
            let mut body = Vec::new();
            let emit = lower_body(self, &mut body)?;
            let breaks = self.loop_breaks.pop().unwrap();
            self.assigned.after_iteration(before);
            self.narrowed = facts;
            let (orelse, falls) = self.loop_else(orelse, breaks, true)?;
            if !emit {
                return Ok((Vec::new(), falls));
            }
            let cursor = self.hidden(Type::Int);
            let stop = self.hidden(Type::Int);
            let step = self.hidden(Type::Int);
            let clear = vec![cursor, stop, step];
            let output =
                pipelines::scoped_loop(before_iteration, clear, orelse, |orelse| Statement::For {
                    target,
                    cursor,
                    stop,
                    step,
                    args,
                    body,
                    orelse,
                });
            return Ok((output, falls));
        }
        let Iteration::Container { iterable, items } = input else {
            unreachable!("range iteration returned above")
        };
        if written.is_none()
            && !items
            && (matches!(iterable.ty, Type::Tuple(_))
                || self.types.collection_item(iterable.ty).is_some())
        {
            let input = self.prepare_container(iterable, false, &target, false)?;
            return self.lower_prepared_iteration(
                target,
                input,
                orelse,
                before_iteration,
                lower_body,
            );
        }
        if !items && let Some(element) = self.types.cursor_element(iterable.ty) {
            let cursor = self.prepare_cursor(iterable, element);
            return self.lower_prepared_iteration(
                target,
                cursor,
                orelse,
                before_iteration,
                lower_body,
            );
        }
        let iterable = if items {
            iterable
        } else {
            self.json_iteration(iterable)
        };
        if self.can_iterate_stream(iterable.ty) || matches!(iterable.ty, Type::CsvReader(_)) {
            let input = if matches!(iterable.ty, Type::CsvReader(_)) {
                self.prepare_csv_reader(iterable)
            } else {
                self.prepare_file_lines(iterable)
            };
            return self.lower_prepared_iteration(
                target,
                input,
                orelse,
                before_iteration,
                lower_body,
            );
        }
        let mapping = self.types.mapping(iterable.ty);
        let set_element = self.types.readable_set_element(iterable.ty);
        let string = iterable.ty == Type::Str;
        let element = self
            .types
            .iteration_element(iterable.ty, items)
            .or_else(|| written.and_then(|_| self.types.homogeneous_tuple_element(iterable.ty)))
            .ok_or_else(|| {
                let reason = error(
                    self.source,
                    &target,
                    "iteration requires a concrete list, dictionary, set, string, bytes, or range",
                );
                if iterable.ty == Type::Unrepresented {
                    reason.classify(Kind::UnsupportedRepresentation)
                } else {
                    reason
                }
            })?;
        // A private forward cursor can borrow the UTF-8 bytes of an exact string.
        let (iterable, encoded_bytes) = match iterable {
            Expr {
                kind: ExprKind::Builtin(Builtin::Encode, mut args),
                ..
            } if !self.graph.plain_native => (args.pop().expect("encode receiver"), true),
            iterable => (iterable, false),
        };
        let indexed = mapping.is_none()
            && set_element.is_none()
            && self.types.deque_element(iterable.ty).is_none()
            && !string
            && !encoded_bytes;
        if !indexed && !items {
            let cursor = self.container_cursor(iterable, false, false);
            let kind = if encoded_bytes {
                ir::IterNextKind::Utf8Byte
            } else if string {
                ir::IterNextKind::String
            } else {
                ir::IterNextKind::Generic
            };
            let input =
                pipelines::Prepared::pull_cursor(cursor, element, kind, |ty, _| self.hidden(ty));
            return self.lower_prepared_iteration(
                target,
                input,
                orelse,
                before_iteration,
                lower_body,
            );
        }
        let mut output = Vec::new();
        let mut cleanup = Vec::new();
        let mut body = Vec::new();
        let (item, pull, step) = if indexed {
            let source = self.hidden(iterable.ty);
            let index = self.hidden(Type::Int);
            let item =
                pipelines::indexed_item(self.local(source), self.local(index), element, false);
            (item, None, Some((iterable, [source, index])))
        } else {
            let (key_type, value_type) = mapping.expect("items iteration requires a dictionary");
            let iterator = self.hidden(Type::Iterator);
            output.push(Statement::Assign(
                iterator,
                self.container_cursor(iterable, true, false),
            ));
            cleanup.push(iterator);
            let key = self.hidden(key_type);
            let value = self.hidden(value_type);
            let ready = self.hidden(Type::Bool);
            body.push(Statement::IterNext {
                kind: ir::IterNextKind::Generic,
                iterator,
                key,
                value: Some(value),
                ready,
            });
            let item = Expr {
                ty: element,
                kind: ExprKind::Tuple(vec![self.local(key), self.local(value)]),
            };
            (item, Some((ready, key, value)), None)
        };
        let mut facts = self.narrowed.clone();
        let before = self.assigned.clone();
        if let Some((ready, _, _)) = pull {
            body.push(pipelines::Prepared::exhaust_if_empty(self.local(ready)));
        }
        let start = body.len();
        if let Some(index) = index {
            self.store_value(
                index,
                self.local(step.as_ref().expect("indexed enumeration").1[1]),
                None,
                Some(&mut body),
            )?;
        }
        unpacking::bind_input(self, target, item, None, &mut body)?;
        assignments::forget_binding_writes(&mut facts, &body[start..]);
        if let Some((_, key, value)) = pull {
            cleanup.extend([key, value]);
            body.extend([key, value].map(Statement::Clear));
        }
        let test = if let Some((iterable, slots)) = step {
            cleanup.extend(slots);
            let step = pipelines::IndexedPull::over(iterable, slots, &mut output);
            body.push(step.advance);
            Some(step.available)
        } else {
            None
        };
        self.loop_breaks.push(None);
        let emit = lower_body(self, &mut body)?;
        let breaks = self.loop_breaks.pop().unwrap();
        self.assigned.after_iteration(before);
        self.narrowed = facts;
        let (orelse, falls) = self.loop_else(orelse, breaks, true)?;
        if !emit {
            return Ok((Vec::new(), falls));
        }
        output.extend(before_iteration);
        let output = pipelines::scoped_loop(output, cleanup, orelse, |orelse| {
            Statement::While(test.unwrap_or_else(|| Expr::boolean(true)), body, orelse)
        });
        Ok((output, falls))
    }

    // A transfer inside this suite can target only the innermost enclosing
    // loop. Temporarily isolate its exits when a handler or finally changes them.
    fn take_breaks(&mut self) -> Option<LocalState> {
        self.loop_breaks.last_mut().and_then(Option::take)
    }

    fn include_breaks(&mut self, previous: Option<LocalState>) {
        if let Some(mut previous) = previous {
            let current = self
                .loop_breaks
                .last_mut()
                .expect("break targets an active loop");
            if let Some(current) = current.as_ref() {
                previous.retain_common(current, self.types, &self.locals);
            }
            *current = Some(previous);
        }
    }

    fn discarded_function_body(&self) -> bool {
        self.block_depth == 1
            && (matches!(self.frame, LexicalFrame::Named(_))
                && self.unrepresented.borrow().is_some())
    }

    /// Control flow and bindings are still checked when this frame has lost its output.
    fn placed_suite(&mut self, statements: ast::Suite<'_>) -> Result<statements::Block, String> {
        let mut body = Vec::new();
        let output = (!self.discarded_function_body()).then_some(&mut body);
        let falls = self.lower_block(statements, output)?;
        Ok((body, falls))
    }

    /// The else suite is outside this loop, so its transfers target an outer loop.
    /// Only normal completion enters else; break states join after it.
    fn loop_else(
        &mut self,
        orelse: ast::Suite<'_>,
        mut breaks: Option<LocalState>,
        can_exhaust: bool,
    ) -> Result<(Vec<Statement>, bool), String> {
        let reachable = self.reachable;
        self.reachable &= can_exhaust;
        let (orelse, falls) = self.placed_suite(orelse)?;
        self.reachable = reachable;
        if can_exhaust && falls {
            self.merge_exit(&mut breaks);
        }
        let falls = breaks.is_some();
        if let Some(exit) = breaks {
            self.restore_state(exit);
        }
        Ok((orelse, falls))
    }

    /// Checks dead syntax too, but merges definite assignment only from reachable exits.
    fn block(&mut self, statements: ast::Suite<'_>) -> Result<(Vec<Statement>, bool), String> {
        let mut body = Vec::new();
        let falls_through = self.lower_block(statements, Some(&mut body))?;
        Ok((body, falls_through))
    }

    /// Check statements in both phases. Keep instructions only during lowering.
    fn lower_block(
        &mut self,
        statements: ast::Suite<'_>,
        output: Option<&mut Vec<Statement>>,
    ) -> Result<bool, String> {
        self.lower_suite(statements, output, Suite::Block)
    }

    fn lower_suite(
        &mut self,
        statements: ast::Suite<'_>,
        mut output: Option<&mut Vec<Statement>>,
        mut suite: Suite<'_>,
    ) -> Result<bool, String> {
        if let Some(reason) = statements.first().and_then(|first| {
            self.graph
                .entry_profile
                .excluded(self.module, first.start())
        }) {
            if let Some(body) = output {
                let message = Expr {
                    ty: Type::Str,
                    kind: ExprKind::Str(reason.to_owned()),
                };
                let exception = Expr {
                    ty: Type::Exception,
                    kind: ExprKind::Exception {
                        kind: exception_kind("ValueError").unwrap(),
                        message: Some(Box::new(message)),
                    },
                };
                body.push(Statement::raise(exception));
            }
            return Ok(false);
        }

        if self.block_depth == 0 && !self.module_scope {
            let function = match suite {
                Suite::Function(f) => Some(f),
                _ => None,
            };
            if let Some(ast::StmtKind::For(last)) = function
                .and_then(|f| f.body().last())
                .map(|node| node.classify())
                && last.orelse().is_empty()
            {
                let targets = imre_ast::ExpressionSequence::subscript(last.target());
                if targets.iter().all(ast::Expr::is_name_expr) {
                    let (reads, stores) = function_scope::expression_bindings(last.iter());
                    for target in targets.iter() {
                        let name = target.as_name_expr().unwrap().id();
                        if !reads.contains(name) && !stores.contains(name) {
                            self.terminal_loop_targets.insert(target.range());
                        }
                    }
                }
            }
            if self.graph.python_optimization() > 0 && !self.interactive_names {
                let (omitted, live) = unbound_locals::omitted_assert_bindings(statements);
                self.omitted_assert_locals = omitted;
                self.omitted_assert_free
                    .retain(|name, _| !live.contains(name));
            }
            let (guarded, nullable) = unbound_locals::local_assignments(self, statements, function);
            self.nullable_assignments = nullable;
            let mut names: Vec<_> = guarded.into_iter().collect();
            names.sort_unstable();
            for name in names {
                // A later assignment shadows the imported ABC throughout this function.
                if self.mapping_class_import(&name) && !self.names.contains_key(&name) {
                    self.declare(&name, Type::BuiltinClass, &statements.at(0))?;
                }
                // Arguments enter already bound; deletion and nonordinary stores were excluded.
                if self
                    .names
                    .get(&name)
                    .is_some_and(|slot| self.assigned.contains(slot))
                {
                    continue;
                }
                // Interactive doctest names use NameError when their binding is missing.
                let flag = self.hidden(Type::Bool);
                self.bound_flags.insert(name, flag);
            }
        }
        let regex_depth = self.regex_guards.len();
        self.block_depth += 1;
        let mut falls_through = true;
        let reachable = self.reachable;
        let enclosing_sum = self.zip_sum_rhs;
        let mut previous_sum = false;
        let mut length_guard = None;
        let mut fallthrough_field = None;
        // Checking an unplaced body still needs the current statement for narrowing.
        let mut discarded = Vec::new();
        // Slots allocated by the current run of plain stores cannot be
        // incoming loop values or bindings from a different branch.
        let mut first_store = self.locals.len();
        let mut overwritten = None;
        for (index, statement) in statements.iter().enumerate() {
            let emitting = output.is_some();
            let body = output.as_deref_mut().unwrap_or(&mut discarded);
            self.reachable = reachable && falls_through;
            if let Suite::Entry(init) = &mut suite
                && init.declaration(self, index, body)?
            {
                falls_through &= self.reachable;
                previous_sum = false;
                length_guard = None;
                fallthrough_field = None;
                first_store = self.locals.len();
                continue;
            }
            let mut fresh = None;
            if let ast::StmtKind::Assign(assignment) = statement.classify()
                && let Some([ast::ExprKind::Tuple(targets)]) = assignment
                    .targets()
                    .as_array()
                    .map(|nodes| nodes.map(|node| node.classify()))
                && let ast::ExprKind::Tuple(values) = assignment.value().classify()
                && targets.elts().len() == values.elts().len()
                && targets.elts().iter().all(ast::Expr::is_name_expr)
                && values
                    .elts()
                    .iter()
                    .all(|v| matches!(v.classify(), ast::ExprKind::List(l) if l.elts().is_empty()))
            {
                // Supply the same layout hints as independent empty-list stores.
                // Normal unpacking still captures the entire RHS before any store.
                for target in targets.elts() {
                    let name = target.as_name_expr().unwrap().id();
                    if !self.names.contains_key(name)
                        && let Some(element) =
                            self.inserted_element(name, false, statements.slice(index + 1..))
                    {
                        let slot = self.declare(name, self.types.list(element), &target)?;
                        self.remember_inferred_owner(slot);
                    }
                }
            }
            if let ast::StmtKind::Assign(assignment) = statement.classify()
                && let Some([ast::ExprKind::Name(name)]) = assignment
                    .targets()
                    .as_array()
                    .map(|nodes| nodes.map(|node| node.classify()))
                && !self.names.contains_key(name.id())
                && self.global_assignment(statement).is_none()
            {
                fresh = Some((name, assignment.value()));
                let later = &statements.slice(index + 1..);
                if assignment.value().is_none_literal_expr()
                    && self.overwritten_placeholder(name.id(), later.first())
                {
                    overwritten = Some(name);
                    continue;
                }
                self.hint_weak_lookup(assignment.value(), *later);
                let empty_list = matches!(assignment.value().classify(), ast::ExprKind::List(list) if list.elts().is_empty())
                    || matches!(assignment.value().classify(), ast::ExprKind::If(choice) if self.absent_list_arm(choice).is_some());
                let empty_dict = matches!(assignment.value().classify(), ast::ExprKind::Dict(dict) if dict.items().is_empty())
                    || self.empty_constructor(assignment.value(), "dict");
                let empty_set = self.empty_constructor(assignment.value(), "set");
                let default_list = assignment.value().as_call_expr().is_some_and(|call| {
                    self.is_defaultdict_constructor(call.func()) && self.default_list_factory(call)
                });
                let returned = || {
                    later.iter().any(|statement| matches!(statement.classify(), ast::StmtKind::Return(ret) if matches!(ret.value().map(|node|node.classify()), Some(ast::ExprKind::Name(value)) if value.id() == name.id())))
                };
                let context = if assignment.value().is_lambda_expr() && !self.module_scope {
                    self.local_lambda_context(name.id(), *later)
                } else if (empty_list && self.types.element(self.returns).is_some()
                    || empty_dict && self.types.mapping(self.returns).is_some()
                    // A local initialized to None can be filled by a later
                    // branch or loop. A direct return supplies the slot ABI,
                    // never a fact about whether the assignment executes.
                    || !self.module_scope
                        && assignment.value().is_none_literal_expr()
                        && self.types.payload(self.returns).is_some()
                        && assignment.targets().iter().any(|target| {
                            self.graph.session.inferred_local_definitions(self.module, target).is_some()
                        }))
                    && returned()
                {
                    Some(self.returns)
                } else if empty_list && later.iter().any(|s| matches!(s.classify(), ast::StmtKind::Assign(a)
                    if matches!(&a.value().classify(), ast::ExprKind::Name(value) if value.id() == name.id())
                    && a.targets().iter().any(|target| matches!(target.classify(), ast::ExprKind::Subscript(sub)
                        if matches!(&sub.slice().classify(), ast::ExprKind::Slice(_)) && self.target_context(target, None) == Some(self.types.list(documents::ANY)))))) {
                    Some(self.types.list(documents::ANY))
                } else if default_list || matches!(assignment.value().classify(), ast::ExprKind::ListComp(comp)
                    if matches!(&comp.elt().classify(), ast::ExprKind::List(items) if items.elts().is_empty()))
                {
                    self.inserted_nested_list(name.id(), default_list, *later)
                } else if empty_dict {
                    self.inserted_mapping(name.id(), *later)
                } else if !self.module_scope
                    && let ast::ExprKind::ListComp(comp) = assignment.value().classify()
                    && inference::returned_mixed_list(name.id(), comp, *later)
                {
                    Some(self.types.list(Type::ObjectValue))
                } else if empty_list || empty_set {
                    self.inserted_element(name.id(), empty_set, *later)
                        .map(|ty| if empty_list { self.types.list(ty) } else { self.types.set(ty) })
                } else {
                    self.selection_layout(name.id(), assignment.value(), *later)
                };
                if let Some(ty) = context {
                    let slot = self.declare(name.id(), ty, &name)?;
                    if empty_list || empty_set {
                        self.remember_inferred_owner(slot);
                    }
                }
            }
            let sum = zip_sums::rhs(statement);
            self.zip_sum_rhs = sum.filter(|_| {
                !self.graph.plain_native
                    && self.inference.is_none()
                    && (previous_sum || statements.get(index + 1).and_then(zip_sums::rhs).is_some())
            });
            previous_sum = sum.is_some();
            let tuple = length_guard.and_then(|guard| self.guarded_tuple(statement, guard));
            let enclosing_tuple = std::mem::replace(&mut self.fixed_tuple, tuple);

            let ops = body.len();
            let continues = if fresh.is_some()
                && let Some((site, buffer)) = self.list_fill(statement, statements.get(index + 1))
                && let ast::StmtKind::Assign(init) = statement.classify()
            {
                self.fill_target = Some(site);
                self.assign(init.targets().at(0), buffer, Some(body))?;
                true
            } else if let Some((name, value)) = fresh
                && self.name_generator(name, value, body)?
            {
                true
            } else if let Some(stores) = self.convert_fresh_integer_input(statement, first_store)? {
                statements::append_block(body, stores);
                true
            } else if !self.module_scope
                && self.block_depth == 1
                && fresh.is_some()
                && let Some((target, parser)) = self
                    .saved_datetime_parser(statement, calendar::ParserBinding::Local(statements))
            {
                self.assign(target, parser, Some(body))?;
                true
            } else {
                let depth = self.present_fields.len();
                self.guard_immediate_field(statements.slice(index..=index), fallthrough_field);
                // A loop joins its own exits. A later statement can inspect an if for narrowing.
                let scratch = match statement.classify() {
                    ast::StmtKind::For(_) => false,
                    ast::StmtKind::If(_) | ast::StmtKind::Assert(_) => {
                        statements.get(index + 1).is_some_and(|next| {
                            next.is_return_stmt()
                                || next.is_if_stmt()
                                || next.is_for_stmt()
                                || next.is_expr_stmt()
                                || length_guard.is_some()
                        })
                    }
                    _ => true,
                };
                let output = (emitting || scratch).then_some(&mut *body);
                let result = self.statement(statement, output);
                self.present_fields.truncate(depth);
                result?
            };
            if let Some(name) = overwritten.take() {
                // Every normal exit has performed the first store. Reset an
                // older owner at the original None assignment on re-entry.
                let slot = self
                    .names
                    .get(name.id())
                    .copied()
                    .ok_or_else(|| self.unsupported_builtin("loop assignment", &name))?;
                self.assigned.insert(slot);
                if emitting {
                    body.insert(ops, Statement::Clear(slot));
                }
            }
            if !statement.is_assign_stmt() {
                first_store = self.locals.len();
            }
            let lowered = &mut body[ops..];
            fallthrough_field = records::fallthrough_field(self.types, lowered);
            self.fixed_tuple = enclosing_tuple;
            if !self.module_scope
                && let Some((name, rhs)) = fresh
            {
                self.widen_reassigned_text(name, rhs, lowered, statements.slice(index + 1..))?;
            }
            length_guard = self
                .list_length_guard(statement)
                .or_else(|| length_guard.filter(|guard| fixed_tuples::preserves(*guard, lowered)));
            self.remember_regex_assignment(statement, body, ops, statements.slice(index + 1..));
            if let Some(flag) =
                unbound_locals::assigned(statement).and_then(|n| self.bound_flags.get(n))
            {
                body.push(Statement::Assign(*flag, Expr::boolean(true)));
            }
            if let Suite::Entry(init) = &mut suite {
                init.local_statement(self, index, ops..body.len());
            }
            if self.discarded_function_body() && emitting {
                *body = Vec::new();
                output = None;
            }
            if !emitting {
                discarded.clear();
            }
            falls_through &= continues;
            // The closed guard selected a nonreturning suite. Discovery
            // re-enters this code if a later call widens its parameter.
            // Do not request methods that reachability already excluded.
            if !continues
                && !self.module_scope
                && let ast::StmtKind::If(branch) = statement.classify()
                && branch.elif_else_clauses().is_empty()
                && self.singleton_none_guard(branch.test()) == Some(true)
            {
                break;
            }
        }
        self.reachable = reachable;
        self.zip_sum_rhs = enclosing_sum;
        self.regex_guards.truncate(regex_depth);
        self.block_depth -= 1;
        if self.block_depth == 0
            && let Some(site) = self.named_generators.unconsumed()
        {
            return Err(error(
                self.source,
                &site,
                "a private generator requires a native iterator consumer",
            ));
        }
        Ok(falls_through)
    }

    fn defer_layout_error(&self, site: &impl Ranged) {
        self.unrepresented.borrow_mut().get_or_insert_with(|| {
            self.classified_error(
                Kind::UnsupportedRepresentation,
                site,
                "this operation needs a fixed type. Use separate variables for different types",
            )
        });
    }

    /// Refuse in-place updates unless the native representation preserves operand identity.
    fn defer_in_place_addition(
        &self,
        op: ast::Operator,
        left: Type,
        right: Type,
        source: &impl Ranged,
    ) -> Result<bool, String> {
        if op == ast::Operator::Add
            && (left == Type::Unrepresented
                || right == Type::Unrepresented
                || (left == right && self.types.element(left).is_some()))
        {
            let failure = self.unsupported_builtin("in-place addition", source);
            if !self.missing_operation(&failure) {
                return Err(failure);
            }
            return Ok(true);
        }
        Ok(false)
    }

    fn missing_operation(&self, failure: &Failure) -> bool {
        // Installed modules can have unsupported initializers too. Keep
        // the originating error while checking dependent module reads.
        if !failure.is_representation() {
            return false;
        }
        self.unrepresented
            .borrow_mut()
            .get_or_insert_with(|| failure.clone());
        true
    }

    /// Check-only operands cannot leave the source region in an executable body.
    fn finish_region<T>(&self, result: Result<T, String>) -> Result<T, String> {
        match (result, self.unrepresented.take()) {
            (Ok(_), Some(failure)) => Err(failure),
            (Err(later), Some(first)) if later.is_representation() => Err(first),
            (Err(Failure::Pending { .. }), Some(first @ Failure::Pending { .. })) => Err(first),
            (result, _) => result,
        }
    }

    fn with_call_highlighting<T>(
        &mut self,
        statement: ast::Stmt<'_>,
        lower: impl FnOnce(&mut Self) -> T,
    ) -> T {
        let enclosing = std::mem::replace(
            &mut self.unhighlighted_call,
            imre_ast::unhighlighted_call(statement),
        );
        let result = lower(self);
        self.unhighlighted_call = enclosing;
        result
    }

    fn statement(
        &mut self,
        statement: ast::Stmt<'_>,
        output: Option<&mut Vec<Statement>>,
    ) -> Result<bool, String> {
        // The trailing entry script is lowered as a block rather than by
        // the module initializer. Apply the same proof to top-level guards.
        if self.module == self.graph.entry
            && matches!(statement.classify(), ast::StmtKind::If(_))
            && let Some(index) = imre_ast::statement_at(
                self.graph.modules[self.module].parsed.syntax().body(),
                statement.start(),
            )
            && self.graph.unused_global(DefinitionId {
                module: self.module,
                statement: index,
            })
        {
            return Ok(true);
        }
        let result =
            self.with_call_highlighting(statement, |cx| cx.lower_statement(statement, output));

        if let Err(error) = &result {
            match statement.classify() {
                ast::StmtKind::Expr(expression)
                    if matches!(error, Failure::Pending { .. })
                        && self.inference.is_some()
                        && self.graph.modules[self.module].is_program_source()
                        && narrowing::expression_assignments(expression.value()).is_empty() =>
                {
                    // The value is discarded. Check independent later statements, but keep
                    // this dependency for the next inference round.
                    let mut blocked = self.unrepresented.borrow_mut();
                    if !matches!(*blocked, Some(Failure::Pending { .. })) {
                        *blocked = Some(error.clone());
                    }
                    return Ok(true);
                }
                ast::StmtKind::Expr(_) | ast::StmtKind::Assert(_)
                    if self.missing_operation(error) =>
                {
                    return Ok(true);
                }
                ast::StmtKind::Assign(assign)
                    if let Some([ast::ExprKind::Name(target)]) = assign
                        .targets()
                        .as_array()
                        .map(|nodes| nodes.map(|node| node.classify()))
                        && self.missing_operation(error) =>
                {
                    if self.global_assignment(statement).is_some() {
                        return Ok(true);
                    }
                    // Only the representation of the store failed. Normal successors see
                    // its binding, including the type required by a prior declaration.
                    let name = target.id();
                    let ty = self
                        .names
                        .get(name)
                        .map_or(Type::Unrepresented, |&slot| self.locals[slot]);
                    let slot = self.declare(name, ty, &target)?;
                    self.assigned_value(slot, &Expr::unrepresented());
                    return Ok(true);
                }
                _ => {}
            }
        }
        result
    }

    fn lower_statement(
        &mut self,
        statement: ast::Stmt<'_>,
        output: Option<&mut Vec<Statement>>,
    ) -> Result<bool, String> {
        let checking = output.is_none();
        let mut discarded = Vec::new();
        let body = output.unwrap_or(&mut discarded);
        if let Some(calls) = self.graph.local_static_import(
            self.module,
            statement,
            self.binding_reads.get_mut(),
            &self.globals.local,
        ) {
            self.calls.extend(calls.iter().copied());
            body.extend(calls.iter().copied().map(module_values::initializer_call));
            return Ok(true);
        }
        if let ast::StmtKind::ImportFrom(import) = statement.classify()
            && let Some(bindings) = self.local_sys_import(import)?
        {
            statements::append_block(body, bindings);
            return Ok(true);
        }

        if self.module_scope && local_functions::type_variable(self.graph, self.module, statement) {
            return Ok(true);
        }
        if self.classes.parsers.declaration(self.module, statement) {
            return Ok(true);
        }
        let module = &self.graph.modules[self.module];
        if let ast::StmtKind::Global(global) = statement.classify() {
            if !self.module_scope
                && !global.names().iter().all(|name| {
                    self.graph.session.unused_global_declaration(self.module, name)
                        || matches!(module.bindings.get(name.as_str()), Some(Binding::Value(first))
                        if first.module == self.module && module.rebound_values.contains(&first.statement))
                })
            {
                // The lexical frame binds these names in its defining module.
                let failure = self.unsupported_builtin("a named module binding", &statement);
                if !self.missing_operation(&failure) {
                    return Err(failure);
                }
            }
            return Ok(true);
        }
        if let Some(first) = self.global_assignment(statement) {
            body.push(self.replace_global(first, statement)?);
            return Ok(true);
        }
        // A refused representation still contributes argument and receiver facts to inference.
        // finish_region discards its body after the remaining operands have been checked.

        if let ast::StmtKind::Assert(assertion) = statement.classify() {
            if self.graph.python_optimization() > 0 {
                assertion_syntax::validate(self.source, assertion)?;
                return Ok(true);
            }
            let test = self.condition(assertion.test())?;
            let successful = self.local_state();
            self.apply_facts(assertion.test(), false);
            let failure = self.ordinary_exception(
                exception_kind("AssertionError").unwrap(),
                assertion.msg(),
                &assertion,
            );
            self.restore_state(successful);
            let failure = failure?;
            self.apply_facts(assertion.test(), true);
            if !checking {
                // The message and any of its effects belong exclusively
                // to the failing edge, including a message that raises.
                body.push(Statement::If(
                    test,
                    Vec::new(),
                    vec![Statement::raise(failure)],
                ));
            }
            return Ok(true);
        }
        if checking {
            match statement.classify() {
                ast::StmtKind::If(branch) => return self.if_chain(branch, None),
                ast::StmtKind::For(loop_) => return Ok(self.iteration(loop_, false)?.1),
                _ => {}
            }
        }
        let (operation, continues) = self.source_statement(statement, body)?;

        body.extend(operation);
        Ok(continues)
    }

    fn specialized_statement(
        &mut self,
        statement: ast::Stmt<'_>,
    ) -> Result<statements::Block, String> {
        let result = match statement.classify() {
            ast::StmtKind::ClassDef(class) if !self.module_scope => {
                self.define_local_class(class)?;
                None
            }
            ast::StmtKind::AnnAssign(assign) if !imre_ast::annotation_visits_target(assign) => None,
            ast::StmtKind::AnnAssign(assign)
                if let Some(operands) = bare_target_operands(assign.target()) =>
            {
                let mut body = Vec::new();
                for operand in operands {
                    let (effect, continues) = self.effect(operand)?;
                    body.extend(effect);
                    if !continues {
                        return Ok((body, false));
                    }
                }
                return Ok((body, true));
            }
            ast::StmtKind::AnnAssign(assign)
                if let ast::ExprKind::Name(name) = assign.target().classify() =>
            {
                let document = documents::annotation(self.graph, self.module, assign.annotation());
                let table_hint = self.document_table_hint(assign.annotation());
                let ty = if let Some(weak) = self.annotated_weak_mapping(assign)? {
                    weak
                } else if document == Some(documents::ANY) {
                    Type::ObjectValue
                } else if table_hint {
                    Type::JsonObject
                } else {
                    annotation_in_class(
                        assign.annotation(),
                        self.graph,
                        self.module,
                        self.classes.declarations,
                        self.types,
                        self.class,
                    )?
                };
                let ty = assign
                    .value()
                    .and_then(|rhs| self.stream_registry(rhs, ty))
                    .unwrap_or(ty);
                if let Some(slot) = self.names.get(name.id()) {
                    self.inferred_owners.remove(slot);
                }
                let document = if ty == Type::JsonObject {
                    Some(documents::MAP)
                } else {
                    document
                };
                let list_site = (!self.names.contains_key(name.id())
                    && matches!(assign.value().map(|node|node.classify()), Some(ast::ExprKind::List(list)) if list.elts().is_empty())
                    && self.types.element(ty) == Some(self.types.list(Type::ObjectValue))
                    && documents::collects_lists(self.graph, self.module, assign.annotation()))
                    .then(|| assign.start().to_u32());
                let ty = if list_site.is_some_and(|site| {
                    self.types
                        .collects_document_lists(self.module, site, self.class)
                }) {
                    self.types.list(documents::LIST)
                } else {
                    ty
                };
                // A float annotation also admits integers. Python keeps the
                // original value, including precision and its runtime type.
                // Select tagged storage before checking the first assignment.
                let ty = if !self.module_scope
                    && ty == Type::Float
                    && !self.names.contains_key(name.id())
                    && assign.value().is_some_and(|value| {
                        self.graph.session.scalar_type(self.module, value) == Some(Type::Int)
                    }) {
                    self.types.int_or_float()
                } else {
                    ty
                };
                let checked = match (assign.value(), document) {
                    // A local object annotation allows any value. Preserve a
                    // closed field representation when reflection already
                    // supplies it. Ordinary objects keep the declared layout.
                    (Some(rhs), None)
                        if let Some(call) = rhs.as_call_expr()
                            && !self.module_scope
                            && ty == Type::ObjectValue
                            && self.unshadowed_builtin(call.func(), "getattr") =>
                    {
                        Some(self.expr_expected_if(rhs, ty, |_, actual| {
                            matches!(actual, Type::PythonAst(_))
                        })?)
                    }
                    // The open inner dict supplies no schema. An existing tagged
                    // value keeps its shape until a lookup or method needs it.
                    (Some(rhs), _) if table_hint => {
                        Some(self.expr_expected_if(rhs, ty, |_, t| {
                            matches!(t, documents::ANY | documents::MAP)
                        })?)
                    }
                    (Some(rhs), Some(document)) => {
                        let writable = ty == Type::JsonObject
                            && self
                                .types
                                .writable_map(self.module, assign.annotation().start().to_u32());
                        // A nonempty constant display used only as a document
                        // can share a reader with parsed data. A subsequent
                        // store through any tracked alias requests a distinct
                        // layout at the original allocation, never a copy.
                        let value = if ty == Type::JsonObject
                            && !writable
                            && matches!(rhs.classify(), ast::ExprKind::Dict(d) if !d.items().is_empty())
                            && documents::constant(rhs)
                        {
                            self.expr_expected(rhs, ty)?
                        } else {
                            self.document_annotation_value(rhs, ty, document)?
                        };
                        if writable {
                            self.require_writable_map(&value);
                        }
                        Some(value)
                    }
                    _ => None,
                };
                let ty = checked.as_ref().map_or(ty, |value| value.ty);
                let declaration = TypeDeclaration {
                    module: self.module,
                    annotation: assign.annotation().range(),
                };
                // A dominating new annotation evaluates its RHS against the previous binding.
                let outer_local =
                    !self.module_scope && self.block_depth == 1 && self.local_functions.is_empty();
                let replacement = self.names.get(name.id()).copied().filter(|&old| {
                    outer_local && self.locals[old] != ty && assign.value().is_some()
                });
                let slot = if let Some(old) = replacement {
                    old
                } else {
                    let slot = self.declare(name.id(), ty, &name)?;
                    self.bind_declared_type(slot, declaration);
                    if let Some(site) = list_site {
                        self.document_list_sites.insert(slot, site);
                    } else {
                        self.document_list_sites.remove(&slot);
                    }
                    slot
                };
                if let Some(rhs) = &assign.value() {
                    let value = checked
                        .map_or_else(|| self.annotated_local_value(*rhs, ty, declaration), Ok)?;
                    if self.ends_before_assignment(
                        &value,
                        imre_ast::ExpressionSequence::Multiple(Default::default()),
                    )? {
                        if let Some(old) = replacement {
                            let slot = self.replacement_slot(name.id(), old, ty);
                            self.bind_declared_type(slot, declaration);
                        }
                        return Ok((vec![Statement::Expr(value)], false));
                    }
                    self.declare_container(&value, declaration, rhs);
                    if replacement.is_some() {
                        let statements = self.replace_local(name.id(), slot, ty, value);
                        self.bind_declared_type(self.names[name.id()], declaration);
                        return Ok((statements, true));
                    }
                    self.assigned_value(slot, &value);
                    let statement = Statement::Assign(slot, value);
                    Some(statement)
                } else {
                    None
                }
            }
            ast::StmtKind::AugAssign(assign) => {
                if let ast::ExprKind::Subscript(target) = assign.target().classify() {
                    let list = self.expr(target.value())?;
                    let list = self.mutation_receiver(list, &target)?;
                    if self.types.dictionary_fields(list.ty).is_some() {
                        return Err(error(
                            self.source,
                            &target,
                            "augmented TypedDict stores are unsupported",
                        ));
                    }
                    let (key, element) = if let Some(mapping) = self.types.mapping(list.ty) {
                        mapping
                    } else {
                        let element = self.types.indexed_element(list.ty).ok_or_else(|| {
                            error(
                                self.source,
                                &target,
                                "augmented item assignment requires a typed list or dictionary",
                            )
                        })?;
                        (Type::Int, element)
                    };
                    let index = if matches!(list.ty, Type::Deque(_)) {
                        self.integer_index(target.slice())?
                    } else {
                        self.expr_expected(target.slice(), key)?
                    };
                    let value = self.expr(assign.value())?;
                    if self.defer_in_place_addition(assign.op(), element, value.ty, &target)? {
                        return Ok((Vec::new(), true));
                    }
                    if !matches!(element, Type::Int | Type::Float) {
                        return Err(error(
                            self.source,
                            &target,
                            "augmented items require int or float storage",
                        ));
                    }
                    let value = self.integer_operand(assign.op(), value, element);
                    let (op, result) = self.binary_op(assign.op(), element, value.ty, statement)?;
                    self.expect(element, result, &statement)?;
                    Some(Statement::AugmentItem(list, index, op, value))
                } else if let ast::ExprKind::Attribute(target) = assign.target().classify() {
                    let receiver = Self::weak_target(self.expr(target.value())?);

                    if let Some(property @ (class, _)) = self.writable_property(receiver.ty, target)
                    {
                        let slot = self.hidden(receiver.ty);
                        let record = Self::exception_record(self.local(slot));
                        let old = self.class_attribute(target, class, Some(record), None)?;
                        let rhs = self.expr(assign.value())?;
                        let combined = self.binary_expr(assign.op(), old, rhs, statement)?;
                        if self.types.element(combined.ty).is_some() {
                            return Err(error(
                                self.source,
                                &target,
                                "in-place list operations are unsupported",
                            ));
                        }
                        let put =
                            self.set_property(property, target, self.local(slot), combined)?;
                        return Ok((
                            vec![Statement::Scope {
                                body: vec![Statement::Assign(slot, receiver), put],
                                clear: vec![slot],
                            }],
                            true,
                        ));
                    }
                    if let Some(field) = self.setup_field(receiver.ty, target.attr().as_str())
                        && matches!(field.ty, Type::Int | Type::Float | Type::Str | Type::Bytes)
                    {
                        // Bind the receiver once. Missing attributes fail before
                        // evaluating the right operand. Its effects may replace
                        // or even delete the field before the final store.
                        let slot = self.hidden(receiver.ty);
                        let old = self.read_setup_field(self.local(slot), target, field)?;
                        let rhs = self.expr(assign.value())?;
                        let combined = self.binary_expr(assign.op(), old, rhs, statement)?;
                        let put =
                            self.store_setup_field(self.local(slot), combined, target, field)?;
                        return Ok((
                            vec![Statement::Scope {
                                body: vec![Statement::Assign(slot, receiver), put],
                                clear: vec![slot],
                            }],
                            true,
                        ));
                    }
                    let (receiver, field, ty) = self.writable_field_value(target, receiver)?;
                    // The AST marks an augmented assignment as a store, but
                    // the old value is read before the right side is evaluated.
                    let ty = match (ty, receiver.ty) {
                        (Type::Unrepresented, Type::Class(class)) => {
                            self.read_field_type(class, field)?
                        }
                        _ => ty,
                    };
                    if matches!(ty, Type::Str | Type::Bytes) && assign.op() == ast::Operator::Add {
                        // Immutable concatenation reads the field once. AugmentField
                        // roots that value across effects in the right-hand side.
                        let rhs = self.expr_expected(assign.value(), ty)?;
                        return Ok((
                            vec![Statement::AugmentField(receiver, field, Binary::Add, rhs)],
                            true,
                        ));
                    }
                    if matches!(ty, Type::Union(_)) && ty == self.types.int_or_float() {
                        // Hold the receiver until the store. The ordinary numeric
                        // union operation captures the old value before the RHS,
                        // even if the latter writes through another alias.
                        let slot = self.hidden(receiver.ty);
                        let old = Expr {
                            ty,
                            kind: ExprKind::Field(Box::new(self.local(slot)), field),
                        };
                        let rhs = self.expr(assign.value())?;
                        let result = self.binary_expr(assign.op(), old, rhs, statement)?;
                        let value = self.coerce(result, ty, &statement)?;
                        return Ok((
                            vec![Statement::Scope {
                                body: vec![
                                    Statement::Assign(slot, receiver),
                                    Statement::set_field(self.local(slot), field, value),
                                ],
                                clear: vec![slot],
                            }],
                            true,
                        ));
                    }
                    if !matches!(ty, Type::Int | Type::Float) {
                        return Err(error(
                            self.source,
                            &target,
                            "augmented fields require numeric storage or exact string or bytes addition",
                        ));
                    }
                    let value = self.expr(assign.value())?;
                    let value = self.integer_operand(assign.op(), value, ty);
                    let (op, result) = self.binary_op(assign.op(), ty, value.ty, statement)?;
                    self.expect(ty, result, &statement)?;
                    // AugmentField keeps its old value implicit. Expose the
                    // checked integer conversion in the RHS so effect analysis
                    // preserves OverflowError through callers.
                    let value = if ty == Type::Float && value.ty == Type::Int {
                        Expr {
                            ty: Type::Float,
                            kind: ExprKind::Builtin(Builtin::Float(None), vec![value]),
                        }
                    } else {
                        value
                    };

                    Some(Statement::AugmentField(receiver, field, op, value))
                } else if let ast::ExprKind::Name(name) = assign.target().classify() {
                    let left = self.expr(assign.target())?;

                    if assign.op() == ast::Operator::Add && self.types.element(left.ty).is_some() {
                        let left = self.mutation_receiver(left, &assign.target())?;
                        // Check the same inserted items as extend. Python owns the in-place
                        // update and writes the original list back even if the RHS rebinds it.
                        let declaration = self.value_declaration(&left);
                        let origin = self.value_source(&left);
                        self.extend_list(left, assign.value(), None, Builtin::Append)
                            .map_err(|e| e.expected_from(declaration, assign.value().range()))?;
                        if let Some(&slot) = self.names.get(name.id()) {
                            self.assigned.set_value_source(slot, origin);
                        }
                        return Err(self.classified_error(Kind::UnsupportedRepresentation, &statement, "list += requires alias-preserving assignment. Use list.extend(values) when the target stays bound to the same list"));
                    }
                    if assign.op() == ast::Operator::Add
                        && let Some(element) = self.types.deque_element(left.ty)
                    {
                        let value = self.deque_extend(left, element, assign.value(), "__iadd__")?;
                        let mut suite = Vec::with_capacity(1);
                        self.assign(assign.target(), value, Some(&mut suite))?;
                        return Ok((suite, true));
                    }
                    let right = self.expr(assign.value())?;
                    if self.defer_in_place_addition(assign.op(), left.ty, right.ty, &statement)? {
                        if let Some(&slot) = self.names.get(name.id()) {
                            self.assigned_value(slot, &Expr::unrepresented());
                        }
                        return Ok((Vec::new(), true));
                    }
                    let value = if let Some((class, slot)) =
                        self.classes.binary_slot(left.ty, assign.op(), true)
                    {
                        self.record_binary(class, left, right, slot, &statement)?
                    } else if assign.op() == ast::Operator::Add
                        && self.types.byte_buffer(left.ty)
                        && self.types.byte_buffer(right.ty)
                        && (left.ty != Type::Bytes || right.ty != Type::Bytes)
                    {
                        self.buffer_iadd(left, right)
                    } else if assign.op() == ast::Operator::BitOr
                        && matches!(left.ty, Type::Set(_))
                        && left.ty == right.ty
                    {
                        // Hold the original target across evaluation of the
                        // RHS. Mutate that set and store the same owner back.
                        let mut scope = calls::ArgumentScope::default();
                        let target = scope.hold(self, left);
                        scope.body.push(Statement::Expr(Expr {
                            ty: Type::None,
                            kind: ExprKind::Builtin(
                                Builtin::SetUpdate,
                                vec![target.clone(), right],
                            ),
                        }));
                        scope.finish(target)
                    } else if self.types.is_counter(left.ty) {
                        self.counter_math(assign.op(), left, right, true, &statement)?
                    } else if assign.op() == ast::Operator::Div
                        && (left.ty.is_path() || right.ty.is_path())
                    {
                        self.path_join(left, right, &statement)?
                    } else {
                        let mut result = self.binary_expr(assign.op(), left, right, statement)?;
                        self.record_integer_origin(
                            &mut result,
                            statement.range(),
                            assign.target(),
                            assign.value(),
                        );
                        result
                    };
                    if self.types.element(value.ty).is_some() {
                        return Err(error(
                            self.source,
                            &statement,
                            "in-place list operations are unsupported",
                        ));
                    }
                    let mut suite = Vec::with_capacity(1);
                    self.assign(assign.target(), value, Some(&mut suite))?;
                    return Ok((suite, true));
                } else {
                    return Err(error(
                        self.source,
                        &statement,
                        "unsupported assignment target",
                    ));
                }
            }
            ast::StmtKind::Delete(delete) => {
                let mut statements = Vec::new();
                for target in delete.targets() {
                    if matches!(target.classify(), ast::ExprKind::Attribute(_))
                        && self.resolve(target) == Some(Binding::Intrinsic(Intrinsic::Stdout))
                    {
                        statements.push(Statement::Expr(Expr {
                            ty: Type::None,
                            kind: ExprKind::Builtin(Builtin::SysStdoutDelete, vec![]),
                        }));
                        continue;
                    }
                    if matches!(target.classify(), ast::ExprKind::Attribute(_))
                        && self.resolve(target) == Some(Binding::Intrinsic(Intrinsic::BuiltinsLast))
                    {
                        statements.push(Statement::Expr(Expr {
                            ty: Type::None,
                            kind: ExprKind::Builtin(Builtin::BuiltinsDeleteLast, vec![]),
                        }));
                        continue;
                    }
                    if let ast::ExprKind::Name(name) = target.classify()
                        && let Some(&slot) = self.names.get(name.id())
                    {
                        if self.module_scope
                            && let Some(&(site, flag)) = self.module_loop_flags.get(name.id())
                            && delete.range() == site
                            && matches!(self.locals[slot], Type::Str | Type::Bytes | Type::Int)
                        {
                            // An empty loop does not bind its target. Check
                            // each name in deletion order before releasing it.
                            self.module_loop_flags.remove(name.id());
                            statements.push(Statement::If(
                                self.local(flag),
                                vec![],
                                vec![unbound_locals::module_name_failure(name.id())],
                            ));
                            self.assigned.remove(&slot);
                            self.narrowed.remove_mut(&slot);
                            statements.push(Statement::Clear(slot));
                            continue;
                        }
                        match self.locals[slot] {
                            Type::Cursor(_) | Type::SimpleNamespace(_) => {}
                            ty if self.types.is_text_bytes_union(ty)
                                || matches!(
                                    ty,
                                    Type::Str
                                        | Type::Bytes
                                        | Type::ListInt
                                        | Type::List(_)
                                        | Type::TextIO
                                        | Type::BinaryIO
                                        | Type::StringIO
                                        | Type::BytesIO
                                        | Type::TextWrapper
                                        | Type::WeakKeyDict(_)
                                ) =>
                            {
                                // Clear is a write in the ownership pass. A text
                                // argument gets an independent owner, even when
                                // narrowed to one arm at its last use.
                                if self.module_scope
                                    || self.block_depth != 1
                                    || !self.local_functions.is_empty()
                                    || !self.named_generators.is_empty()
                                    || (self.fixed_formals.contains(&slot)
                                        && !self.types.is_text_bytes_union(ty)
                                        && !matches!(ty, Type::Str | Type::Bytes))
                                {
                                    return Err(error(
                                        self.source,
                                        &target,
                                        "del here requires an uncaptured local in the outermost function body",
                                    ));
                                }
                            }
                            _ => {
                                return Err(error(
                                    self.source,
                                    &target,
                                    "del cannot release a local of this type",
                                ));
                            }
                        }
                        if !self.assigned.contains(&slot) {
                            return Err(error(
                                self.source,
                                &target,
                                "deletion requires a bound local",
                            ));
                        }
                        self.assigned.remove(&slot);
                        self.narrowed.remove_mut(&slot);
                        statements.push(Statement::Clear(slot));
                        continue;
                    }
                    if let ast::ExprKind::Attribute(attr) = target.classify() {
                        let receiver = self.expr(attr.value())?;
                        if matches!(receiver.ty, Type::PythonAst(_)) {
                            statements.push(python_ast::delete(receiver, attr.attr().as_str()));
                            continue;
                        }
                        if let Some(delete) =
                            self.delete_late_attribute(&receiver, attr.attr().as_str())
                        {
                            statements.push(delete);
                            continue;
                        }
                        if self
                            .function_list(receiver.ty, attr.attr().as_str())
                            .is_some()
                        {
                            statements.push(Statement::Expr(Expr {
                                ty: Type::None,
                                kind: ExprKind::Builtin(
                                    Builtin::Typing(ir::TypingOperation::DeleteList),
                                    vec![receiver, unpacking::string(attr.attr().as_str())],
                                ),
                            }));
                            continue;
                        }
                        if receiver.ty == Type::Unrepresented
                            || matches!(self.resolve(attr.value()), Some(Binding::Module(_)))
                        {
                            return Err(
                                self.unsupported_builtin("deleting an object attribute", &attr)
                            );
                        }
                        if let Some(name) = self.unsupported_float_attribute(attr, receiver.ty) {
                            return Err(self.unsupported_builtin(name, &attr));
                        }
                        if matches!(receiver.ty, Type::Coroutine(_))
                            && attr.attr().as_str() == "cr_origin"
                        {
                            return Err(self.unsupported_builtin("coroutine.cr_origin", &attr));
                        }
                        if receiver.ty == Type::CodecInfo
                            && matches!(
                                attr.attr().as_str(),
                                "_is_text_encoding" | "incrementaldecoder" | "incrementalencoder"
                            )
                        {
                            return Err(self.unsupported_builtin(attr.attr().as_str(), &attr));
                        }
                        if matches!(receiver.ty, Type::Popen(..)) && attr.attr().as_str() == "poll"
                        {
                            statements.push(Statement::Expr(Expr {
                                ty: Type::None,
                                kind: ExprKind::Builtin(
                                    Builtin::process(ir::ProcessOperation::PopenDeletePoll),
                                    vec![receiver],
                                ),
                            }));
                            continue;
                        }
                        if let Some(class) =
                            self.instance_data_target(receiver.ty, attr.attr().as_str())
                        {
                            statements.push(self.delete_instance_data(class, attr, receiver)?);
                            continue;
                        }
                        if matches!(receiver.ty, Type::SimpleNamespace(_)) {
                            let name = self.namespace_attr_name(attr)?;
                            statements.push(Statement::Expr(Expr {
                                ty: Type::None,
                                kind: ExprKind::Builtin(
                                    Builtin::NamespaceDelete,
                                    vec![receiver, name],
                                ),
                            }));
                            continue;
                        }
                    }
                    if self.module_scope && target.is_name_expr() {
                        if self.graph.private_import_end(self.module, delete) {
                            continue;
                        }
                        return Err(self.unsupported_builtin("deleting a module binding", &target));
                    }
                    let ast::ExprKind::Subscript(target) = target.classify() else {
                        return Err(error(
                            self.source,
                            &target,
                            "deletion requires a dictionary subscript",
                        ));
                    };
                    if let Some(ty) = self.environ_item_type(target.value()) {
                        let key = self.expr_expected(target.slice(), ty)?;
                        statements.push(Statement::Expr(Expr {
                            ty: Type::None,
                            kind: ExprKind::Builtin(
                                Builtin::process(ir::ProcessOperation::EnvironDelete {
                                    bytes: ty == Type::Bytes,
                                }),
                                vec![key],
                            ),
                        }));
                        continue;
                    }
                    let receiver = self.expr(target.value())?;
                    if matches!(receiver.ty, Type::Deque(_)) {
                        let index = self.integer_index(target.slice())?;
                        statements.push(Statement::Expr(Expr {
                            ty: Type::None,
                            kind: ExprKind::Builtin(
                                Builtin::DequeDelete { method: false },
                                vec![receiver, index],
                            ),
                        }));
                        continue;
                    }
                    if let Some(item) = self.types.element(receiver.ty) {
                        self.keep_module_list_layout(&receiver);
                        let mut args = vec![receiver];
                        let (operation, ty) =
                            if let ast::ExprKind::Slice(slice) = target.slice().classify() {
                                self.push_slice_bounds(&mut args, slice_bounds(slice))?;
                                (Builtin::ListDeleteSlice, Type::None)
                            } else {
                                args.push(self.integer_index(target.slice())?);
                                (Builtin::ListRemoveIndex { delete: true }, item)
                            };
                        statements.push(Statement::Expr(Expr {
                            ty,
                            kind: ExprKind::Builtin(operation, args),
                        }));
                        continue;
                    }
                    self.require_writable_map(&receiver);
                    let (key, _) = self.types.mapping(receiver.ty).ok_or_else(|| {
                        error(
                            self.source,
                            &target,
                            "deletion requires a list or dictionary subscript",
                        )
                    })?;
                    let key = self.expr_expected(target.slice(), key)?;
                    self.graph
                        .checked_dict_deletion(self.module, target.range());
                    statements.push(Statement::Expr(Expr {
                        ty: Type::None,
                        kind: ExprKind::Builtin(Builtin::DeleteItem, vec![receiver, key]),
                    }));
                }
                return Ok((statements, true));
            }
            ast::StmtKind::Match(branch) => return self.match_statement(branch),
            ast::StmtKind::While(loop_) => {
                self.invalidate_loop_facts(loop_.body(), None)?;
                for name in narrowing::expression_assignments(loop_.test()) {
                    if let Some(slot) = self.names.get(&name) {
                        self.narrowed.remove_mut(slot);
                        self.assigned
                            .set_type_source(*slot, self.declared_slots.get(slot).copied());
                    }
                }
                let test = self.condition(loop_.test())?;
                let entered = match loop_.test().classify() {
                    ast::ExprKind::BooleanLiteral(literal) => Some(literal.value()),
                    ast::ExprKind::NumberLiteral(number)
                        if let ast::Number::Int(n) = number.value() =>
                    {
                        Some(n.as_i64() != Some(0))
                    }
                    _ => None,
                };
                let facts = self.narrowed.clone();
                let before = self.assigned.clone();
                self.apply_facts(loop_.test(), true);
                self.loop_breaks.push(None);
                let (body, _) = self.placed_suite(loop_.body())?;
                let breaks = self.loop_breaks.pop().unwrap();
                self.assigned.after_iteration(before);
                self.narrowed = facts;
                self.apply_facts(loop_.test(), false);
                let can_exhaust = entered != Some(true);
                let (orelse, falls) = self.loop_else(loop_.orelse(), breaks, can_exhaust)?;
                let statement =
                    (!self.discarded_function_body()).then(|| Statement::While(test, body, orelse));
                return Ok((statement.into_iter().collect(), falls));
            }
            ast::StmtKind::With(with_) if !with_.is_async() => {
                let keep_body = !self.discarded_function_body();
                if !with_.body().iter().any(ast::Stmt::is_function_def_stmt) {
                    return self.with_items(with_.items(), with_.body(), keep_body);
                }
                let enclosing = self.local_functions.clone();
                self.collect_suite_definitions(with_.body(), false)?;
                let result = self.with_items(with_.items(), with_.body(), keep_body);
                self.local_functions = enclosing;
                return result;
            }
            ast::StmtKind::With(with_) if self.asynchronous => {
                return self.async_with(with_.items(), with_.body());
            }
            ast::StmtKind::Import(_) | ast::StmtKind::ImportFrom(_)
                if self.graph.command_startup.is_some() =>
            {
                return Err(self.unsupported_builtin("a conditional or local import", &statement));
            }
            ast::StmtKind::Import(_) | ast::StmtKind::ImportFrom(_) if !self.suite_imports => None,
            ast::StmtKind::Import(_) | ast::StmtKind::ImportFrom(_)
                if self.module_scope && self.in_try_body =>
            {
                return Err(self.unsupported_builtin("a protected import", &statement));
            }
            ast::StmtKind::TypeAlias(_) => {
                return Err(self.unsupported_builtin("type alias declaration", &statement));
            }
            _ => {
                return Err(error(
                    self.source,
                    &statement,
                    "unsupported statement in the Imre subset",
                ));
            }
        };
        Ok((result.into_iter().collect(), true))
    }

    /// Sealed files and direct temporary-directory scopes share normal finally
    /// transfers. An independent root keeps cleanup tied to the entered resource
    /// when the visible target is rebound or a later manager fails to enter.
    fn with_items(
        &mut self,
        items: ast::NodeList<'_, ast::kind::WithItem>,
        body: ast::Suite<'_>,
        keep_body: bool,
    ) -> Result<(Vec<Statement>, bool), String> {
        contexts::with_items(
            self,
            items.iter().enumerate(),
            |scope, (index, item), out| {
                scope.acquire_with(
                    out,
                    item,
                    items.slice(index + 1..),
                    body,
                    keep_body || items.len() > 1,
                )
            },
            |scope, protected| {
                if let Some(failure) = scope.missing_first_import(body) {
                    if keep_body {
                        protected.push(failure);
                    }
                    return Ok(false);
                }
                scope.lower_block(body, keep_body.then_some(protected))
            },
        )
    }

    fn acquire_with<'s>(
        &mut self,
        out: &'s mut Vec<Statement>,
        item: ast::WithItem<'_>,
        remaining: ast::NodeList<'_, ast::kind::WithItem>,
        body: ast::Suite<'_>,
        keep_region: bool,
    ) -> Result<contexts::Protected<'s>, String> {
        use std::ops::ControlFlow::{Break, Continue};
        if let ast::ExprKind::Call(call) = item.context_expr().classify()
            && self.resolve(call.func()) == Some(Binding::Intrinsic(Intrinsic::CatchWarnings))
        {
            if !call.arguments().keywords().is_empty() {
                return Err(self.unsupported_builtin("warnings.catch_warnings", &call));
            }
            self.arguments(call, &[], None)?;
            let mut protected = Vec::new();
            if let Some(target) = &item.optional_vars() {
                self.store_value(*target, Expr::none(), None, Some(&mut protected))?;
            }
            let action = |op| {
                Statement::Expr(Expr {
                    ty: Type::None,
                    kind: ExprKind::Builtin(op, vec![]),
                })
            };
            return Ok(Continue(contexts::enter_native(
                out,
                vec![action(Builtin::WarningScopeEnter)],
                protected,
                Vec::new(),
                action(Builtin::WarningScopeExit),
                Vec::new(),
            )));
        }
        let temporary = if let ast::ExprKind::Call(call) = item.context_expr().classify()
            && matches!(
                self.resolve(call.func()),
                Some(Binding::Intrinsic(Intrinsic::TemporaryDirectory))
            ) {
            Some(call)
        } else {
            None
        };
        let manager = if let Some(call) = temporary {
            self.temporary_directory(call)?
        } else {
            self.expr(item.context_expr())?
        };
        if let Type::RedirectStdout { string_io } = manager.ty {
            let stream = if string_io {
                Type::StringIO
            } else {
                Type::TextIO
            };
            return Ok(Continue(self.enter_redirect(out, item, manager, stream)?));
        }
        if let Type::Class(class) = manager.ty
            && self.classes.declarations.definitions[class].context_manager
        {
            self.context_scope(out, item, remaining, body, class, manager)?;
            return Ok(Break(true));
        }
        if let Type::Class(class) = manager.ty
            && self.unittest_context(class)
        {
            self.assert_raises_scope(out, item, remaining, body, class, manager)?;
            return Ok(Break(true));
        }
        if let Type::Class(class) = manager.ty {
            let record = &self.classes.declarations.definitions[class];
            if record.name == "_SubTestContext"
                && self.graph.modules[record.definition.module].is_bundled("unittest")
            {
                self.subtest_scope(out, item, remaining, body, class, manager)?;
                return Ok(Break(true));
            }
        }
        if self.types.payload(manager.ty).unwrap_or(manager.ty) == Type::HandlerLock {
            return Ok(Continue(self.handler_lock_context(out, item, manager)?));
        }
        if let Type::Class(class) = manager.ty
            && self.bundled_mock_class(class, "_DictionaryPatch")
        {
            return Ok(Continue(
                self.mock_dictionary_context(out, item, class, manager)?,
            ));
        }
        // A Python subclass of a bundled server can still use the
        // inherited context protocol. Keep virtual server_close dispatch
        // for that protocol, including when the receiver has subclasses.
        let server = match manager.ty {
            Type::Class(class) if self.inherits_tcpserver_context(class) => Some(class),
            _ => None,
        };
        // Python looks up both special methods on the class. Demand the
        // methods of the actual receiver rather than rooting all context
        // protocols merely because some unrelated module uses a with block.
        if let Type::Class(class) = manager.ty
            && server.is_none()
            && !self.graph.modules[self.classes.declarations.definitions[class]
                .definition
                .module]
                .bundled
            && self.classes.source_method(class, "__enter__").is_some()
            && self.classes.source_method(class, "__exit__").is_some()
        {
            self.require_protocol(class, "__enter__", &item.context_expr())?;
            self.require_protocol(class, "__exit__", &item.context_expr())?;
            self.context_scope(out, item, remaining, body, class, manager)?;
            return Ok(Break(true));
        }
        if matches!(manager.ty, Type::NullContext(_)) {
            return Ok(Continue(self.enter_null_context(out, item, manager)?));
        }
        if matches!(
            manager.ty,
            Type::GeneratorContext | Type::YieldingContext { .. }
        ) {
            let may_suppress = matches!(
                manager.ty,
                Type::YieldingContext {
                    may_suppress: true,
                    ..
                }
            );
            let protected = self.enter_generator_context(out, item, manager)?;
            if may_suppress {
                protected.extend(self.suppressed_with_body(remaining, body)?);
                return Ok(Break(true));
            }
            return Ok(Continue(protected));
        }
        let stored = self.types.directory_value(manager.ty);
        let archive = manager.ty == Type::ZipFile;
        let token = matches!(manager.ty, Type::ContextToken(_));
        let lock = manager.ty == Type::ThreadLock;
        let pool = manager.ty == Type::ThreadPool;
        let socket = manager.ty == Type::Socket;
        let popen = matches!(manager.ty, Type::Popen(..));
        let context_methods = if let Type::Class(class) = manager.ty {
            let owner = &self.classes.declarations.definitions[class];
            self.graph.modules[owner.definition.module]
                .closes_context(&owner.name)
                .then(|| {
                    let methods = &self.classes.methods[class];
                    (methods["__enter__"].id, methods["close"].id)
                })
        } else {
            None
        };
        let file = self.types.is_line_stream(manager.ty);
        if temporary.is_none()
            && stored.is_none()
            && !archive
            && !token
            && !socket
            && !lock
            && !pool
            && server.is_none()
            && !popen
            && context_methods.is_none()
            && !file
        {
            let failure = error(
                self.source,
                &item.context_expr(),
                "with requires a supported file, socket, ZIP archive, or directory context",
            );
            if manager.ty == Type::Unrepresented {
                let failure = failure.classify(Kind::UnsupportedRepresentation);
                if self.missing_operation(&failure) {
                    // __enter__ supplies the optional target. Its storage is unknown,
                    // but the same checker can bind it and check the protected suite.
                    if let Some(target) = &item.optional_vars() {
                        self.store_value(*target, Expr::unrepresented(), None, None)?;
                    }
                    return Ok(Continue(out));
                }
                return Err(failure);
            }
            return Err(failure);
        }
        let captured = self.hidden(manager.ty);
        let mut protected = (keep_region || !file).then(Vec::new);
        if let Some(target) = &item.optional_vars() {
            let ast::ExprKind::Name(name) = target.classify() else {
                return Err(error(
                    self.source,
                    target,
                    "with targets must be local names",
                ));
            };
            let value = if let Some(ty) = stored {
                paths::operation(
                    ir::PathOperation::ContextEnter,
                    ty,
                    vec![self.local(captured)],
                )
            } else {
                self.local(captured)
            };
            if matches!(manager.ty, Type::TextIO | Type::BinaryIO)
                && let Some(slot) = self.stored_name(name.id())
                && self.locals[slot] != manager.ty
                && matches!(self.locals[slot], Type::TextIO | Type::BinaryIO)
                && !self.declared_slots.contains_key(&slot)
                && !self.fixed_formals.contains(&slot)
                && contexts::independent_file_targets(
                    self.graph.modules[self.module].parsed.syntax().body(),
                    name.id(),
                )
            {
                let stores = self.replace_local(name.id(), slot, value.ty, value);
                if let Some(body) = protected.as_mut() {
                    body.extend(stores);
                }
            } else {
                self.assign(*target, value, protected.as_mut())?;
            }
        }
        // The binding is checked even when the sealed file's cleanup region is discarded.
        let Some(protected) = protected else {
            return Ok(Continue(out));
        };
        // The server cleanup is a checked virtual call. Preserve the protected
        // suite's first failure before checking its possible close methods.
        let server_body = if server.is_some() {
            Some(self.with_items(remaining, body, true)?)
        } else {
            None
        };
        let mut statements = vec![Statement::Assign(captured, manager)];
        if let Some((enter, _)) = context_methods {
            self.calls.insert(enter);
            let receiver = self.local(captured);
            statements.push(Statement::Expr(Expr {
                ty: receiver.ty,
                kind: ExprKind::Call(enter, ir::CallArgs::positional(vec![receiver])),
            }));
        } else if file {
            statements.push(Statement::Expr(Expr {
                ty: Type::None,
                kind: ExprKind::Builtin(Builtin::TextEnter, vec![self.local(captured)]),
            }));
        } else if lock {
            statements.push(Statement::Expr(Expr {
                ty: Type::Bool,
                kind: ExprKind::Builtin(
                    Builtin::process(ir::ProcessOperation::LockAcquire),
                    vec![
                        self.local(captured),
                        Expr::boolean(true),
                        Expr {
                            ty: Type::Float,
                            kind: ExprKind::Float(-1.0),
                        },
                    ],
                ),
            }));
        }
        let cleanup = if stored.is_some() {
            Builtin::Path(ir::PathOperation::ContextExit)
        } else if temporary.is_some() {
            Builtin::Path(ir::PathOperation::CleanupTemporaryDirectory)
        } else if popen {
            Builtin::process(ir::ProcessOperation::PopenExit)
        } else if token {
            Builtin::ContextVar(ir::ContextOperation::ExitToken)
        } else if lock {
            Builtin::process(ir::ProcessOperation::LockRelease)
        } else if pool {
            Builtin::process(ir::ProcessOperation::PoolShutdown { wait: true })
        } else if socket {
            Builtin::Socket(ir::SocketOp::Close)
        } else if archive {
            Builtin::ZipClose
        } else {
            Builtin::TextClose
        };
        let cleanup = if let Some(class) = server {
            self.tcpserver_context_exit(class, self.local(captured), item.context_expr())?
        } else {
            let kind = if let Some((_, id)) = context_methods {
                self.calls.insert(id);
                ExprKind::Call(id, ir::CallArgs::positional(vec![self.local(captured)]))
            } else {
                ExprKind::Builtin(cleanup, vec![self.local(captured)])
            };
            Expr {
                ty: Type::None,
                kind,
            }
        };
        let protected = contexts::enter_native(
            out,
            statements,
            protected,
            Vec::new(),
            Statement::Expr(cleanup),
            vec![captured],
        );
        Ok(match server_body {
            Some(tail) => Break(contexts::finish(protected, tail)),
            None => Continue(protected),
        })
    }

    /// Imported exception aliases resolve by identity; a spelling alone cannot
    /// turn an arbitrary first-party definition into a builtin category.
    /// Class-form raises construct a new instance, just like an explicit call.
    fn simple_exception(&mut self, call: ast::ExprCall<'_>, kind: u32) -> Result<Expr, String> {
        let value = self.exception_constructor(call, kind)?;

        Ok(value)
    }

    fn exception_constructor(
        &mut self,
        call: ast::ExprCall<'_>,
        kind: u32,
    ) -> Result<Expr, String> {
        if self.is_import_error(kind) {
            return self.import_error(call, kind, None);
        }
        if kind == imre_ast::exceptions::Kind::PatternError as u32 {
            let Some([message]) = call.arguments().args().as_array() else {
                return Err(
                    self.unsupported_builtin("a re.PatternError without one message", &call)
                );
            };
            self.reject_builtin_keywords(call)?;
            return Ok(Expr {
                ty: Type::Exception,
                kind: ExprKind::Exception {
                    kind,
                    message: Some(Box::new(self.expr_expected(message, Type::Str)?)),
                },
            });
        }
        if kind == 32 {
            return self.system_exit(call, false);
        }
        if matches!(kind, 0 | 18 | 25..=31 | 34) {
            return Err(error(
                self.source,
                &call,
                "this exception category is catch-only",
            ));
        }
        // Pass-only subclasses of Exception inherit its positional arguments.
        // Special builtin payloads and custom initializers are handled separately.
        if call.arguments().keywords().is_empty()
            && call.arguments().args().len() >= 2
            && self
                .types
                .exception_declarations()
                .iter()
                .any(|d| d.id == kind && Some(d.base) == exception_kind("Exception"))
        {
            let mut args = Vec::new();
            for node in call.arguments().args() {
                let value = self.expr(node)?;
                if !self.boxable_value(value.ty) {
                    return Err(error(
                        self.source,
                        &node,
                        "exception arguments require fixed scalar or tuple representations",
                    ));
                }
                args.push(Self::string_value(value));
            }
            let tuple = Expr {
                ty: self.types.tuple(args.iter().map(|arg| arg.ty).collect()),
                kind: ExprKind::Tuple(args),
            };
            return Ok(Expr {
                ty: Type::Exception,
                kind: ExprKind::Builtin(Builtin::ExceptionPositional(kind), vec![tuple]),
            });
        }
        if !call.arguments().keywords().is_empty() || call.arguments().args().len() > 1 {
            return Err(error(
                self.source,
                &call,
                "builtin exceptions accept zero arguments or one typed argument",
            ));
        }
        self.ordinary_exception(kind, call.arguments().args().first(), &call)
    }

    /// The assertion statement and an ordinary one-argument exception
    /// preserve the same object in args. Formatting it early would lose
    /// both the original type and mutations visible through aliases.
    fn ordinary_exception(
        &mut self,
        kind: u32,
        argument: Option<ast::Expr<'_>>,
        site: &impl Ranged,
    ) -> Result<Expr, String> {
        let arg = argument.map(|value| self.expr(value)).transpose()?;
        let arg = match arg {
            Some(v) if matches!(v.ty, Type::StrLiteral(_)) => {
                Some(self.coerce(v, Type::Str, site)?)
            }
            other => other,
        };
        if arg.as_ref().is_some_and(|v| v.ty != Type::Str) {
            let v = arg.unwrap();
            if !matches!(
                v.ty,
                Type::Bool
                    | Type::Int
                    | Type::Float
                    | Type::Bytes
                    | Type::None
                    | Type::ListInt
                    | Type::List(_)
                    | Type::Tuple(_)
                    | Type::Dict(_)
                    | Type::Set(_)
            ) || !dataclass_values::can_format(v.ty, self.types, self.classes)
            {
                return Err(error(
                    self.source,
                    site,
                    "exception argument has no supported Python representation",
                ));
            }
            return Ok(Expr {
                ty: Type::Exception,
                kind: ExprKind::Builtin(Builtin::ExceptionArgument(kind), vec![v]),
            });
        }
        Ok(Expr {
            ty: Type::Exception,
            kind: ExprKind::Exception {
                kind,
                message: arg.map(Box::new),
            },
        })
    }

    fn source_filename(&self) -> String {
        if self.graph.virtual_command && self.module == self.graph.entry {
            "<string>".to_owned()
        } else {
            self.graph
                .module_filename(self.module)
                .to_string_lossy()
                .into_owned()
        }
    }

    fn source_line(&self, start: TextSize) -> u32 {
        self.graph.session.source_line(self.module, start)
    }

    fn fixed_frame(&mut self) -> Arc<ir::FixedFrame> {
        match &self.frame {
            LexicalFrame::Positioned(frame) => Arc::clone(frame),
            LexicalFrame::Named(name) => {
                let frame = Arc::new(ir::FixedFrame {
                    filename: self.source_filename(),
                    function: name.clone(),
                    caller: None,
                });
                self.frame = LexicalFrame::Positioned(Arc::clone(&frame));
                frame
            }
        }
    }

    fn checked_builtin_call(
        &mut self,
        operation: fn(Option<Box<ir::FixedOrigin>>) -> Builtin,
        call: ast::ExprCall<'_>,
        args: &[Expr],
    ) -> Builtin {
        let builtin = operation(None);
        if builtin.contract(args).may_raise {
            operation(Some(Box::new(self.call_origin(call))))
        } else {
            builtin
        }
    }

    fn call_origin(&mut self, call: ast::ExprCall<'_>) -> ir::FixedOrigin {
        self.fixed_origin(call.range(), Some((call.func().end(), b'(')))
    }

    fn fixed_origin(
        &mut self,
        range: TextRange,
        delimiter: Option<(TextSize, u8)>,
    ) -> ir::FixedOrigin {
        let (line, line_start) =
            self.graph
                .session
                .source_line_start(self.module, self.source, range.start());
        let span = self.source.get(range.to_std_range()).and_then(|text| {
            if self.unhighlighted_call == Some(range) || text.contains('\n') {
                return None;
            }
            let start = range.start() - line_start;
            let split = match delimiter {
                Some((prefix, opener)) => {
                    imre_ast::traceback_delimiter(
                        self.source.as_bytes(),
                        prefix.to_usize(),
                        range.end().to_usize(),
                        opener,
                    )? - line_start.to_usize()
                }
                None => start.to_usize(),
            };
            Some([
                start.to_u32(),
                u32::try_from(split).ok()?,
                (range.end() - line_start).to_u32(),
            ])
        });
        ir::FixedOrigin {
            frame: self.fixed_frame(),
            line,
            span,
        }
    }

    fn caught_exception(&self, slot: usize) -> Option<&CaughtException> {
        self.caught_exceptions
            .iter()
            .rev()
            .find(|value| value.slot == slot)
    }

    fn exception_origin(&mut self, exception: Expr, site: &impl Ranged) -> Expr {
        Expr {
            ty: Type::Exception,
            kind: ExprKind::Builtin(
                Builtin::ExceptionOrigin(self.fixed_origin(site.range(), None)),
                vec![exception],
            ),
        }
    }

    /// Binds an explicit native cause, including a member raised from its exception group.
    fn exception_with_cause(
        &mut self,
        raise: ast::StmtRaise<'_>,
        raised: Expr,
        cause: ast::Expr<'_>,
    ) -> Result<(Expr, Option<Expr>), String> {
        if let ExprKind::Builtin(Builtin::Process(ir::ProcessOperation::ExceptionAt, _), args) =
            &raised.kind
            && matches!(
                &args[1].kind,
                ExprKind::Int(_) | ExprKind::Unary(UnaryOp::USub, _)
            )
            && let ExprKind::Local(slot) = args[0].kind
            && let Some(name) = cause.as_name_expr()
            && self.names.get(name.id()) == Some(&slot)
        {
            let group = self.expr_expected(cause, Type::Exception)?;
            let member = Expr {
                ty: Type::Exception,
                kind: ExprKind::Builtin(
                    Builtin::process(ir::ProcessOperation::MemberCause),
                    vec![raised, group],
                ),
            };
            return Ok((member, None));
        }
        // Clearing an explicit cause on the active exception preserves
        // identity without introducing an ownership cycle. Aliases and
        // arbitrary replacement causes still require a fresh exception.
        // Clearing an explicit cause cannot introduce a reference cycle,
        // even when the raised exception is already stored or aliased.
        if cause.is_none_literal_expr() {
            let none = self.expr_expected(cause, self.types.optional(Type::Exception))?;
            return Ok((raised, Some(none)));
        }
        if !matches!(
            raised.kind,
            ExprKind::Exception { .. }
                | ExprKind::Builtin(
                    Builtin::NamedException { .. }
                        | Builtin::ImportErrorNew { .. }
                        | Builtin::ExceptionPositional(_)
                        | Builtin::ExceptionArgument(_),
                    _
                )
        ) && !matches!(&raised.kind,
            ExprKind::Builtin(Builtin::Process(ir::ProcessOperation::ExceptionView, _),args)
                if matches!(args[0].kind, ExprKind::Builtin(Builtin::NamedException { .. } | Builtin::ImportErrorNew { .. }, _)))
        {
            return Err(error(
                self.source,
                &raise,
                "explicit causes require a freshly constructed builtin exception",
            ));
        }
        let expected = self.types.optional(Type::Exception);
        let cause = if let Some(cause) = self.raised_class(cause)? {
            self.coerce(cause, expected, &raise)?
        } else {
            self.expr_expected(cause, expected)?
        };
        Ok((raised, Some(cause)))
    }

    fn raised_class(&mut self, value: ast::Expr<'_>) -> Result<Option<Expr>, String> {
        let Some(kind) = self.exception_category(value) else {
            return Ok(None);
        };
        if self.class_reference(value).is_some()
            || kind == imre_ast::exceptions::Kind::PatternError as u32
        {
            return Err(error(
                self.source,
                &value,
                "raise a constructed exception payload with its required arguments",
            ));
        }
        let exception = if self.is_import_error(kind) {
            self.import_error_value(kind, Vec::new(), vec![], [None; 3])
        } else if kind == 32 {
            Expr {
                ty: Type::Exception,
                kind: ExprKind::Builtin(Builtin::SystemExitNew { omit_none: false }, Vec::new()),
            }
        } else if matches!(kind, 0 | 18 | 25..=31 | 34) {
            return Err(error(
                self.source,
                &value,
                "this exception category is catch-only",
            ));
        } else {
            Expr {
                ty: Type::Exception,
                kind: ExprKind::Exception {
                    kind,
                    message: None,
                },
            }
        };
        Ok(Some(exception))
    }

    fn exception_category(&self, expression: ast::Expr<'_>) -> Option<u32> {
        self.exception_category_with_binding(expression, || self.resolve(expression))
    }

    fn exception_category_with_binding(
        &self,
        expression: ast::Expr<'_>,
        binding: impl FnOnce() -> Option<Binding>,
    ) -> Option<u32> {
        if self.is_class_receiver(expression) {
            return None;
        }
        match binding() {
            Some(Binding::Definition(def))
                if self.classes.declarations.exceptions.contains_key(&def) =>
            {
                Some(self.classes.declarations.exceptions[&def])
            }
            Some(Binding::Intrinsic(Intrinsic::ShutilError)) => Some(64),
            Some(Binding::Intrinsic(Intrinsic::SameFileError)) => Some(65),
            Some(Binding::Intrinsic(Intrinsic::SpecialFileError)) => Some(66),
            Some(Binding::Intrinsic(Intrinsic::CancelledError)) => Some(33),
            Some(Binding::Intrinsic(Intrinsic::UnsupportedOperation)) => Some(19),
            Some(Binding::Intrinsic(Intrinsic::SubprocessError)) => Some(25),
            Some(Binding::Intrinsic(Intrinsic::CalledProcessError)) => Some(26),
            Some(Binding::Intrinsic(Intrinsic::TimeoutExpired)) => Some(27),
            Some(Binding::Intrinsic(Intrinsic::BadGzipFile)) => Some(28),
            Some(Binding::Intrinsic(Intrinsic::BadZipFile)) => Some(36),
            Some(Binding::Intrinsic(Intrinsic::CsvError)) => Some(67),
            Some(Binding::Intrinsic(Intrinsic::Named("socket.timeout" | "_socket.timeout"))) => {
                exception_kind("TimeoutError")
            }
            Some(Binding::Intrinsic(Intrinsic::GaiError)) => Some(68),
            Some(Binding::Intrinsic(Intrinsic::HError)) => Some(72),
            Some(Binding::Intrinsic(Intrinsic::BinasciiError)) => Some(69),
            Some(Binding::Intrinsic(Intrinsic::BinasciiIncomplete)) => Some(70),
            Some(Binding::Intrinsic(Intrinsic::PackageNotFoundError)) => Some(71),
            Some(Binding::Intrinsic(Intrinsic::ZlibError)) => Some(29),
            Some(Binding::Intrinsic(Intrinsic::TomlDecodeError)) => Some(30),
            Some(Binding::Intrinsic(Intrinsic::JsonDecodeError)) => Some(31),
            Some(Binding::Intrinsic(Intrinsic::StatisticsError)) => Some(99),
            Some(Binding::Intrinsic(Intrinsic::NativeException(kind))) => Some(kind as u32),
            Some(Binding::Intrinsic(Intrinsic::StructError)) => Some(100),
            Some(Binding::Intrinsic(Intrinsic::PatternError)) => {
                Some(imre_ast::exceptions::Kind::PatternError as u32)
            }
            Some(Binding::Intrinsic(Intrinsic::Named("getpass.GetPassWarning"))) => {
                Some(imre_ast::exceptions::Kind::GetPassWarning as u32)
            }
            Some(Binding::Intrinsic(Intrinsic::UnidiffParseError)) => Some(52),
            Some(_) => None,
            None => match expression.classify() {
                ast::ExprKind::Name(name) => exception_kind(name.id()),
                _ => None,
            },
        }
    }

    /// A literal builtin constructor cannot raise another exception of its own class.
    /// A handler naming that exact class therefore knows the class of the caught value.
    fn directly_raised_builtin(body: &[Statement], handlers: &[u32]) -> Option<&'static str> {
        let [Statement::Raise(Some(raised))] = body else {
            return None;
        };
        if raised.origin.is_none() || raised.cause.is_some() {
            return None;
        }
        let ExprKind::Exception { kind, message } = &raised.exception.kind else {
            return None;
        };
        if handlers != [*kind]
            || message
                .as_deref()
                .is_some_and(|arg| !matches!(&arg.kind, ExprKind::Str(_)))
        {
            return None;
        }
        let class = imre_ast::exceptions::Kind::try_from_raw(*kind)?;
        (exception_kind(class.name()) == Some(*kind)).then_some(class.name())
    }

    /// Plan storage for one fresh local. Do not declare or initialize it before
    /// checking the RHS, which can raise before the first store takes place.
    fn optional_handler_target(&self, stmt: ast::StmtTry<'_>) -> Option<TextRange> {
        if self.module_scope || !stmt.orelse().is_empty() || !stmt.finalbody().is_empty() {
            return None;
        }
        let Some([ast::StmtKind::Assign(store)]) = stmt
            .body()
            .as_array()
            .map(|nodes| nodes.map(|node| node.classify()))
        else {
            return None;
        };
        let Some([ast::ExprKind::Name(name)]) = store
            .targets()
            .as_array()
            .map(|nodes| nodes.map(|node| node.classify()))
        else {
            return None;
        };
        let [handler] = stmt.handlers().as_array()?;
        let Some([ast::StmtKind::Assign(fallback)]) = handler
            .body()
            .as_array()
            .map(|nodes| nodes.map(|node| node.classify()))
        else {
            return None;
        };
        if handler.name().is_some()
            || !fallback.value().is_none_literal_expr()
            || !matches!(fallback.targets().as_array().map(|nodes|nodes.map(|node|node.classify())), Some([ast::ExprKind::Name(n)]) if n.id() == name.id())
            || self.names.contains_key(name.id())
            || self.nullable_assignments.contains_key(name.id())
            || self.exception_category(handler.type_()?).is_none()
        {
            return None;
        }
        // Only an undeclared function local may acquire this inferred layout.
        let target = &store.targets().at(0);
        if self
            .graph
            .session
            .inferred_local_definitions(self.module, *target)?
            .count()
            != 2
        {
            return None;
        }
        let (reads, writes) = function_scope::expression_bindings(store.value());
        (!reads.contains(name.id()) && !writes.contains(name.id())).then_some(target.range())
    }

    /// A handler may run after any failing operation, before its assignment has
    /// committed. Only incoming definite assignments survive; writes invalidate
    /// incoming optional facts. Finally uses the same conservative entry for all
    /// normal, exceptional, return, and loop exits.
    fn try_statement(
        &mut self,
        try_: ast::StmtTry<'_>,
        output: &mut Vec<Statement>,
    ) -> Result<bool, String> {
        let before = self.assigned.clone();
        let before_facts = self.narrowed.clone();
        let earlier_returns = self.explicit_return;
        let earlier_breaks = if try_.finalbody().is_empty() {
            None
        } else {
            self.take_breaks()
        };
        let outer_body = std::mem::replace(&mut self.in_try_body, true);
        let hint = self.optional_handler_target(try_);
        let previous = std::mem::replace(&mut self.optional_handler_store, hint);
        let failure = self.missing_first_import(try_.body());
        let import_failed = failure.is_some();
        let outer_cleanup = self.generator_cleanup;
        self.generator_cleanup |= !try_.finalbody().is_empty();
        let protected = if let Some(failure) = failure {
            Ok((vec![failure], false))
        } else {
            self.block(try_.body())
        };
        self.optional_handler_store = previous;
        self.in_try_body = outer_body;
        let (body, body_falls) = protected?;
        let reachable = self.reachable;
        self.reachable &= body_falls;
        let (orelse, else_falls) = if import_failed {
            // A failed import never executes the success suite.
            (Vec::new(), false)
        } else {
            self.placed_suite(try_.orelse())?
        };
        self.generator_cleanup = outer_cleanup;
        self.reachable = reachable;
        let mut normal_exit = (body_falls && else_falls).then(|| self.local_state());

        let mut handler_assigned = before.clone();
        // Releasing a definitely bound cursor cannot raise. A handler can only
        // be reached before a trailing deletion of plain locals takes effect.
        let protected_prefix = if let Some((prefix, (ast::StmtKind::Delete(last),))) = try_
            .body()
            .split_last_chunk()
            .map(|(tail, [node0])| (tail, (node0.classify(),)))
            && last.targets().iter().all(ast::Expr::is_name_expr)
        {
            prefix
        } else {
            try_.body()
        };
        let (mut deleted, raises) = narrowing::protected_deletions(protected_prefix);
        for name in &deleted {
            if let Some(slot) = self.names.get(name) {
                handler_assigned.remove(slot);
            }
        }
        let mut handler_facts = before_facts.clone();
        let mut assigned = narrowing::assigned_names(try_.body());
        for name in &assigned {
            if let Some(slot) = self.names.get(name) {
                handler_facts.remove_mut(slot);
                handler_assigned.set_type_source(*slot, self.declared_slots.get(slot).copied());
            }
        }
        let suspended =
            self.generator_item.is_some() && native_generators::suspends_in(try_.body());
        let mut handlers = Vec::new();
        for (index, handler) in try_.handlers().iter().enumerate() {
            self.assigned = handler_assigned.clone();
            self.narrowed = handler_facts.clone();
            let categories = if let Some(target) = &handler.type_() {
                let expressions = imre_ast::ExpressionSequence::subscript(*target);
                let mut kinds = Vec::with_capacity(expressions.len());
                for expression in expressions.iter() {
                    if let Some(kind) = self
                        .exception_category(expression)
                        .or_else(|| self.fixed_testcase_failure_kind(expression))
                    {
                        kinds.push(kind);
                        continue;
                    }
                    match self.resolve(expression) {
                        Some(Binding::Intrinsic(Intrinsic::Named(name @ "lzma.LZMAError"))) => {
                            return Err(self.unsupported_builtin(name, &expression));
                        }
                        _ => {
                            return Err(error(
                                self.source,
                                &expression,
                                "exception handlers require fixed builtin categories",
                            ));
                        }
                    }
                }
                (kinds.len() == expressions.len()).then_some(kinds)
            } else {
                if index + 1 != try_.handlers().len() {
                    return Err(error(self.source, &handler, "a bare handler must be last"));
                }
                None
            };
            let matcher = if let Some(kinds) = categories {
                ir::ExceptionMatcher::Categories(kinds)
            } else {
                if handler.type_().is_some() {
                    return Err(error(
                        self.source,
                        &handler,
                        "exception handlers require fixed exception categories",
                    ));
                }
                ir::ExceptionMatcher::Any
            };
            // Native producers implement close as an early return. Check
            // resolved categories here, so aliases cannot hide a catch-all.
            if suspended {
                use imre_ast::exceptions::Kind;
                let catches_close = match &matcher {
                    ir::ExceptionMatcher::Any => true,
                    ir::ExceptionMatcher::Categories(kinds) => kinds.iter().any(|&kind| {
                        Kind::try_from_raw(kind)
                            .is_some_and(|expected| Kind::GeneratorExit.matches(expected))
                    }),
                };
                if catches_close {
                    return Err(error(
                        self.source,
                        &handler,
                        "a suspended generator cannot intercept GeneratorExit",
                    ));
                }
            }
            let fresh_target = !self.module_scope
                && self.block_depth == 1
                && handler
                    .name()
                    .as_ref()
                    .is_some_and(|n| self.stored_name(n.as_str()).is_none());
            let name = handler
                .name()
                .as_ref()
                .map(|name| {
                    let (ty, kinds) = match &matcher {
                        ir::ExceptionMatcher::Categories(kinds) => {
                            (Type::Exception, kinds.as_slice())
                        }
                        _ => (Type::Unrepresented, &[][..]),
                    };
                    let slot = self.declare(name.as_str(), ty, name)?;
                    self.assigned.insert(slot);
                    self.narrowed.remove_mut(&slot);
                    if let [kind] = kinds
                        && let Some((&def, _)) = self
                            .classes
                            .declarations
                            .exceptions
                            .iter()
                            .find(|(_, id)| *id == kind)
                        && let Some(&class) = self.classes.declarations.ids.get(&def)
                    {
                        self.narrowed.insert_mut(slot, Type::NamedException(class));
                    }
                    if !kinds.is_empty() && kinds.iter().all(|kind| self.is_import_error(*kind)) {
                        self.narrowed.insert_mut(slot, Type::ImportException);
                    }
                    if !kinds.is_empty() && kinds.iter().all(|kind| *kind == 27) {
                        self.narrowed.insert_mut(slot, Type::TimeoutExpired);
                    }
                    Ok::<_, Failure>(slot)
                })
                .transpose()?;
            let before_handler = name.and_then(|_| self.take_breaks());
            let capture_depth = self.caught_exceptions.len();
            let caught = name.zip(handler.name()).and_then(|(slot, target)| {
                let ir::ExceptionMatcher::Categories(kinds) = &matcher else {
                    return None;
                };
                Some((slot, target, kinds))
            });
            if caught.is_some() || !try_.finalbody().is_empty() {
                let writes = narrowing::assigned_names(handler.body());
                if let Some((slot, target, kinds)) = caught
                    && !writes.contains(target.as_str())
                {
                    self.caught_exceptions.push(CaughtException {
                        slot,
                        builtin_class: Self::directly_raised_builtin(&body, kinds),
                        fields: processes::process_error_view(raises, &body, self.types, kinds),
                    });
                }
                if !try_.finalbody().is_empty() {
                    assigned.extend(writes);
                }
            }
            let (handler_body, falls) = self.placed_suite(handler.body())?;
            self.caught_exceptions.truncate(capture_depth);
            if let Some(name) = name {
                self.assigned.remove(&name);
                self.narrowed.remove_mut(&name);
                // The exception target is deleted even when a handler breaks.
                if let Some(Some(exits)) = self.loop_breaks.last_mut() {
                    exits.assigned.remove(&name);
                    exits.narrowed.remove_mut(&name);
                }
                self.include_breaks(before_handler);
                if fresh_target
                    && !self.declared_slots.contains_key(&name)
                    && self.local_functions.is_empty()
                {
                    // Every exit leaves this fresh exception target unbound.
                    // A later store can choose an independent representation.
                    self.unstored_targets.insert(name);
                }
            }
            if falls {
                self.merge_exit(&mut normal_exit);
            }
            if !self.discarded_function_body() {
                handlers.push(ir::ExceptHandler {
                    matcher,
                    name,
                    body: handler_body,
                });
            }
        }

        let has_normal_exit = normal_exit.is_some();
        let finish = |checker: &Self, finalbody| {
            let output = (!checker.discarded_function_body()).then_some(output);
            statements::finish_try(output, body, handlers, orelse, has_normal_exit, finalbody)
        };
        let (mut normal_assigned, normal_facts) = normal_exit
            .map(|exit| (exit.assigned, exit.narrowed))
            .unwrap_or_default();

        if try_.finalbody().is_empty() {
            self.assigned = normal_assigned;
            self.narrowed = normal_facts;
            self.explicit_return |= earlier_returns;
            return Ok(finish(self, (Vec::new(), true)));
        }
        self.assigned = before;
        self.narrowed = before_facts;
        deleted.extend(narrowing::deleted_names(
            try_.body().slice(protected_prefix.len()..),
        ));
        assigned.extend(narrowing::assigned_names(try_.orelse()));
        deleted.extend(narrowing::deleted_names(try_.orelse()));
        for handler in try_.handlers() {
            deleted.extend(narrowing::deleted_names(handler.body()));
            if let Some(name) = &handler.name()
                && let Some(slot) = self.names.get(name.as_str())
            {
                self.assigned.remove(slot);
                self.narrowed.remove_mut(slot);
            }
        }
        for name in deleted {
            if let Some(slot) = self.names.get(&name) {
                self.assigned.remove(slot);
            }
        }
        for name in assigned {
            if let Some(slot) = self.names.get(&name) {
                self.narrowed.remove_mut(slot);
                self.assigned
                    .set_type_source(*slot, self.declared_slots.get(slot).copied());
            }
        }
        // Pending breaks must pass through finally. Its own transfers replace
        // them; successful completion adds its assignments and invalidates any
        // optional facts it may have changed, rather than recording an early
        // "broken" flag before the final completion is known.
        let pending_breaks = self.take_breaks();
        let protected_returns = std::mem::replace(&mut self.explicit_return, earlier_returns);
        let outer_finally = std::mem::replace(&mut self.in_finally, true);
        let final_result = self.placed_suite(try_.finalbody());
        self.in_finally = outer_finally;
        let (finalbody, final_falls) = final_result?;
        self.explicit_return |= final_falls && protected_returns;
        let deleted = narrowing::deleted_names(try_.finalbody());
        if final_falls && let Some(mut pending) = pending_breaks {
            let final_state = self.local_state();
            let written = narrowing::assigned_names(try_.finalbody())
                .into_iter()
                .filter_map(|name| self.names.get(&name).copied())
                .collect::<HashSet<_>>();
            let deleted = deleted
                .iter()
                .filter_map(|name| self.names.get(name).copied())
                .collect::<HashSet<_>>();
            for slot in &deleted {
                pending.assigned.remove(slot);
            }
            for slot in written.iter().chain(&deleted) {
                pending.narrowed.remove_mut(slot);
                pending
                    .assigned
                    .set_type_source(*slot, self.declared_slots.get(slot).copied());
            }
            pending.assigned.extend(&final_state.assigned);
            for (&slot, &ty) in final_state.narrowed.iter() {
                pending.narrowed.insert_mut(slot, ty);
            }
            self.include_breaks(Some(pending));
        }
        self.include_breaks(earlier_breaks);
        for name in deleted {
            if let Some(slot) = self.names.get(&name) {
                normal_assigned.remove(slot);
            }
        }
        // Keep the facts established by the shared finally across interrupted paths.
        self.assigned.extend(&normal_assigned);
        Ok(finish(self, (finalbody, final_falls)))
    }

    fn lower_if_suite(
        &mut self,
        suite: ast::Suite<'_>,
        output: Option<&mut Vec<Statement>>,
        imports: bool,
    ) -> Result<bool, String> {
        let outer = std::mem::replace(&mut self.suite_imports, imports);
        let result = self.lower_block(suite, output);
        self.suite_imports = outer;
        result
    }

    /// Unreachable writes still decide which names are local in Python.
    /// Discard them only for existing slots or variables confined to this
    /// suite. For destructuring require every target to be an existing
    /// local slot. Preserve global writes and named expressions.
    fn dead_suite_preserves_bindings(&self, body: ast::Suite<'_>) -> bool {
        let Some((first, last)) = body.first().zip(body.last()) else {
            return true;
        };
        let region = TextRange::new(first.start(), last.end());
        body.iter().all(|stmt| match stmt.classify() {
            ast::StmtKind::Expr(s) => narrowing::expression_assignments(s.value()).is_empty(),
            // A dead return cannot contribute a result type. Its operand
            // can still create a local via a named expression. Leave
            // suspension and module-level diagnostics to the usual checks.
            ast::StmtKind::Return(s) if !self.module_scope && self.generator_item.is_none() => s
                .value()
                .is_none_or(|value| narrowing::expression_assignments(value).is_empty()),
            ast::StmtKind::Raise(s) => s
                .exc()
                .iter()
                .chain(&s.cause())
                .all(|operand| narrowing::expression_assignments(*operand).is_empty()),
            ast::StmtKind::Assign(s)
                if !self.module_scope && self.global_assignment(stmt).is_none() =>
            {
                narrowing::expression_assignments(s.value()).is_empty()
                    && match s.targets() {
                        items0
                            if let Some([ast::ExprKind::Name(name)]) = items0
                                .as_array()
                                .map(|nodes| nodes.map(|node| node.classify())) =>
                        {
                            self.names.contains_key(name.id())
                                || self.graph.modules[self.module]
                                    .name_confined_to(name.id(), region)
                        }
                        items0
                            if let Some([ast::ExprKind::Tuple(target)]) = items0
                                .as_array()
                                .map(|nodes| nodes.map(|node| node.classify())) =>
                        {
                            target.elts().iter().all(|item| {
                                item.as_name_expr()
                                    .is_some_and(|name| self.names.contains_key(name.id()))
                            })
                        }
                        _ => false,
                    }
            }
            _ => false,
        })
    }

    fn singleton_none_guard(&self, test: ast::Expr<'_>) -> Option<bool> {
        let (operand, present) = narrowing::none_identity(test.as_compare_expr()?, true)?;
        let name = operand.as_name_expr()?.id();
        if let Some(slot) = self.stored_name(name) {
            if self.assigned.contains(&slot)
                && self.assigned.value_source(slot) == Some(ValueSource::OmittedNone)
            {
                return Some(!present);
            }
            return (self.locals[slot] == Type::None
                && self.assigned.contains(&slot)
                && (self.fixed_formals.contains(&slot)
                    || self.declared_slots.contains_key(&slot)))
            .then_some(!present);
        }
        if self.graph.reachable_only() {
            return self.graph.absent_condition(self.module, test);
        }
        None
    }

    fn if_chain(
        &mut self,
        branch: ast::StmtIf<'_>,
        mut arm: Option<&mut Vec<Statement>>,
    ) -> Result<bool, String> {
        let clauses = &branch.elif_else_clauses();
        // A concrete None formal can be the current, provisional result
        // of solving an optional argument. A later concrete call widens
        // the parameter and invalidates the body before final emission.
        // Never infer presence from an annotation or conditional store.
        if let Some(taken) = self.singleton_none_guard(branch.test())
            && (clauses.is_empty()
                || matches!(clauses.as_array(), Some([other]) if other.test().is_none())
                || (taken
                    && self.graph.reachable_only()
                    && clauses.iter().all(|clause| {
                        self.dead_suite_preserves_bindings(clause.body())
                            && clause.test().as_ref().is_none_or(|test| {
                                narrowing::expression_assignments(*test).is_empty()
                            })
                    })))
        {
            let condition = self.condition(branch.test())?;
            if let Some(output) = arm.as_deref_mut() {
                output.push(Statement::Expr(condition));
            }
            if taken {
                return self.lower_block(branch.body(), arm);
            }
            if let Some(other) = clauses.first() {
                return self.lower_block(other.body(), arm);
            }
            return Ok(true);
        }
        let conditions = self
            .graph
            .if_clauses(self.module, branch, self.graph.reachable_only());
        let mut otherwise = None;
        let mut remaining_imports = self.suite_imports;
        let mut else_field = None;
        let mut else_global = None;
        let mut joined = None;
        let mut falls_at_cutoff = None;
        let mut exit_fixed = false;
        let mut last_test = branch.test();
        let mut remaining_singletons = None;
        for (index, (test, body, taken)) in conditions.enumerate() {
            if taken == Some(false) {
                continue;
            }
            let Some(test) = test.filter(|_| taken.is_none()) else {
                otherwise = Some(body);
                break;
            };
            // A literal true takes the remaining suites' import paths.
            let imports = match test.as_boolean_literal_expr() {
                Some(literal) => literal.value() && std::mem::take(&mut remaining_imports),
                None => remaining_imports,
            };
            last_test = test;
            self.branch_layouts(body, clauses.slice(index..))?;
            let condition = self.condition(test)?;

            let known = self.instance_condition(&condition);
            if self.graph.reachable_only()
                && let Some(taken) = known
                && let Some([other]) = clauses.as_array()
                && other.test().is_none()
                && let Some(names) = literal_binding_names(body)
                && literal_binding_names(other.body()) == Some(names)
            {
                // Both suites declare exactly these locals. The dead constants
                // cannot constrain the slots initialized by the reachable suite.
                self.apply_facts(test, taken);
                let selected = if taken { body } else { other.body() };
                // A type test can still evaluate a call or raise on its operand.
                if let Some(body) = arm.as_deref_mut() {
                    body.push(Statement::Expr(condition));
                }
                return self.lower_block(selected, arm);
            }
            if self.graph.reachable_only()
                && self.generator_item.is_some()
                && index == 0
                && let Some(value) = self.guarded_tokenizer(branch)
                && let Some([ast::StmtKind::Assign(binding)]) = body
                    .as_array()
                    .map(|nodes| nodes.map(|node| node.classify()))
            {
                if let Some(output) = arm.as_deref_mut() {
                    output.push(Statement::Expr(condition));
                }
                self.assign(binding.targets().at(0), value, arm)?;
                return Ok(true);
            }
            // A closed producer may choose between two callback signatures
            // with an identity test on its encoding parameter. Retain the
            // evaluated test. A non-singleton optional still needs both arms.
            if self.graph.reachable_only()
                && self.generator_item.is_some()
                && index == 0
                && let Some([other]) = clauses.as_array()
                && other.test().is_none()
                && let ast::ExprKind::Compare(cmp) = test.classify()
                && matches!(cmp.ops().as_array(), Some([CmpOp::Is]))
                && let Some([ast::ExprKind::Name(value), ast::ExprKind::NoneLiteral(_)]) = cmp
                    .operands()
                    .as_array()
                    .map(|nodes| nodes.map(|node| node.classify()))
                && let Some(&slot) = self.names.get(value.id())
                && self.assigned.contains(&slot)
                && matches!(self.locals[slot], Type::None | Type::Str)
                && let Some([ast::StmtKind::Assign(then)]) = body
                    .as_array()
                    .map(|nodes| nodes.map(|node| node.classify()))
                && let Some([ast::StmtKind::Assign(otherwise)]) = other
                    .body()
                    .as_array()
                    .map(|nodes| nodes.map(|node| node.classify()))
                && let (Some([ast::ExprKind::Name(a)]), Some([ast::ExprKind::Name(b)])) = (
                    then.targets()
                        .as_array()
                        .map(|nodes| nodes.map(|node| node.classify())),
                    otherwise
                        .targets()
                        .as_array()
                        .map(|nodes| nodes.map(|node| node.classify())),
                )
                && a.id() == b.id()
                && [&then.value(), &otherwise.value()].iter().all(|expr| {
                    expr.as_call_expr().is_some_and(|call| {
                        self.resolve(call.func())
                            == Some(Binding::Intrinsic(Intrinsic::Declaration(
                                "_tokenize.TokenizerIter",
                            )))
                    })
                })
            {
                let taken = self.locals[slot] == Type::None;
                self.apply_facts(test, taken);
                if let Some(output) = arm.as_deref_mut() {
                    output.push(Statement::Expr(condition));
                }
                return self.lower_block(if taken { body } else { other.body() }, arm);
            }
            let before = self.local_state();
            self.apply_clause_facts(test, true, remaining_singletons);
            let view = if known == Some(false)
                && let ExprKind::Builtin(Builtin::IsInstance(classes), operands) = &condition.kind
                && let [ir::InstanceType::Exact(ty)] = classes.as_slice()
                && let [operand] = operands.as_slice()
                && let ExprKind::Local(slot) = operand.kind
            {
                Some((slot, *ty))
            } else {
                None
            };
            let view_depth = self.unevaluated_views.len();
            if let Some((slot, ty)) = view {
                self.narrowed.insert_mut(slot, ty);
                self.unevaluated_views.push((slot, ty));
            }
            let guard_depth = self.regex_guards.len();
            if let Some(guard) = self.regex_guard(&condition, body) {
                self.regex_guards.push(guard);
            }
            let subscript_depth = self.present_subscripts.len();
            if let Some(read) = self.immediate_present_subscript(test, body) {
                self.present_subscripts.push(read);
            }
            let field_depth = self.present_fields.len();
            self.enter_namespace_guards(test, true, body);
            if let Some(proof) = self.branch_field(body, &condition, true) {
                self.present_fields.push(proof);
            }
            // In reachable-only mode, an impossible compatibility guard's
            // expression-only body contains no local declarations to preserve.
            if let Some(other) = clauses.get(index).filter(|clause| clause.test().is_none()) {
                else_field = self.branch_field(other.body(), &condition, false);
                else_global = module_values::present_global(&condition, false);
            }
            let then_global = module_values::present_global(&condition, true);
            let yes = arm.take().map(|output| {
                let (yes, no) = statements::push_if(output, condition);
                arm = Some(no);
                yes
            });
            let yes = if self.graph.reachable_only()
                && known == Some(false)
                && self.dead_suite_preserves_bindings(body)
            {
                Ok(false)
            } else {
                if view.is_some() {
                    // Evaluate the original condition. The selected layout cannot enter
                    // this suite, but every written statement still gets checked.
                    self.lower_if_suite(body, None, imports)
                } else {
                    self.with_present_global(then_global, |cx| {
                        cx.lower_if_suite(body, yes, imports)
                    })
                }
            };
            self.unevaluated_views.truncate(view_depth);
            self.present_fields.truncate(field_depth);
            self.regex_guards.truncate(guard_depth);
            self.present_subscripts.truncate(subscript_depth);
            let yes_falls = yes?;
            if yes_falls && known != Some(false) && !exit_fixed {
                self.merge_exit(&mut joined);
            }
            self.restore_state(before);
            remaining_singletons = self.apply_clause_facts(test, false, remaining_singletons);
            if known == Some(true) {
                // Later clauses are still checked. Their facts matter for checking
                // dead code only when this prefix has no normal exit of its own.
                falls_at_cutoff.get_or_insert(joined.is_some());
                exit_fixed = joined.is_some();
            }
        }
        // A proven true condition excludes this fallback. The condition
        // itself remains live (including calls and exceptions). Preserve
        // any declarations that may affect reachable name resolution.
        let no_falls = if self.graph.reachable_only()
            && falls_at_cutoff.is_some()
            && otherwise.is_some_and(|body| self.dead_suite_preserves_bindings(body))
        {
            false
        } else if let Some(tail) = otherwise {
            let guards = self.present_fields.len();
            self.enter_namespace_guards(last_test, false, tail);
            self.present_fields.extend(else_field);
            let result = self.with_present_global(else_global, |cx| {
                cx.lower_if_suite(tail, arm, remaining_imports)
            });
            self.present_fields.truncate(guards);
            result?
        } else {
            true
        };
        if no_falls && !exit_fixed {
            self.merge_exit(&mut joined);
        }
        let falls = falls_at_cutoff.unwrap_or(joined.is_some());
        if let Some(joined) = joined {
            self.restore_state(joined);
        }
        Ok(falls)
    }

    /// These values can provide a fresh storage layout at a direct local assignment.
    fn rebindable_owner(&self, ty: Type) -> bool {
        matches!(ty, Type::Bytes | Type::Path)
            || self.types.element(ty).is_some()
            || self.types.set_element(ty).is_some()
    }

    /// Record fresh, unannotated function locals, including tuple-unpacking targets.
    fn remember_inferred_owner(&mut self, slot: usize) {
        if !self.module_scope
            && self.block_depth == 1
            && self.local_functions.is_empty()
            && self.rebindable_owner(self.locals[slot])
        {
            self.inferred_owners.insert(slot);
        }
    }

    /// Bind following source reads to the replacement slot.
    fn replacement_slot(&mut self, name: &str, old: usize, ty: Type) -> usize {
        let slot = self.hidden(ty);
        if self.inferred_owners.remove(&old) {
            self.inferred_owners.insert(slot);
        }
        self.names.insert(name.to_owned(), slot);
        slot
    }

    /// A straight-line rebind publishes the new slot before releasing the old owner.
    fn replace_local(&mut self, name: &str, old: usize, ty: Type, value: Expr) -> Vec<Statement> {
        let slot = self.replacement_slot(name, old, ty);
        self.assigned_value(slot, &value);
        self.assigned.remove(&old);
        self.narrowed.remove_mut(&old);
        vec![Statement::Assign(slot, value), Statement::Clear(old)]
    }

    /// A dominating assignment may replace an unannotated None
    /// binding with an optional scalar or a parsed namespace. Keep
    /// the old slot until evaluation succeeds, including argv reads.
    /// A previously captured slot cannot change layout.
    fn can_replace_none(&self, slot: usize, name: &str, value: &Expr) -> bool {
        self.block_depth == 1
            && !self.module_scope
            && matches!(self.locals[slot], Type::None)
            && (matches!(self.types.payload(value.ty), Some(Type::Str | Type::Bytes))
                || (matches!(value.ty, Type::Class(class) if self.classes.parsers.namespace(class))
                    && matches!(value.kind, ExprKind::Builtin(Builtin::ParseArgs { .. }, _))))
            && !self.declared_slots.contains_key(&slot)
            && !self
                .local_functions
                .values()
                .any(|b| b.may_capture(slot, name))
    }

    /// In a straight-line initializer a delegating record can take over
    /// a binary parameter's local name. Its new layout is checked from
    /// here on. Never modify the entry parameter or a captured slot.
    fn can_bind_stream_delegate(&self, name: ast::ExprName<'_>, slot: usize, ty: Type) -> bool {
        let Some(id) = self.class else { return false };
        let class = &self.classes.declarations.definitions[id];
        let Some(init) = class.initializer else {
            return false;
        };
        let function = &class.methods[init];
        self.super_initializer.is_some()
            && self.block_depth == 1
            && !self.module_scope
            && self.local_functions.is_empty()
            && self.named_generators.is_empty()
            && self.locals[slot] == Type::BinaryIO
            && self.assigned.contains(&slot)
            && function
                .node()
                .parameters()
                .iter_non_variadic()
                .any(|p| p.name().as_str() == name.id())
            && function.node().body().iter().any(|stmt| {
                matches!(stmt.classify(), ast::StmtKind::Assign(assign)
                if assign.targets().last().is_some_and(|target| target.range() == name.range()))
            })
            && matches!(ty, Type::Class(id)
                if matches!(self.classes.declarations.definitions[id].attribute_delegate,
                    Some(crate::classes::AttributeDelegate::Field(_))))
    }

    fn stored_name(&self, name: &str) -> Option<usize> {
        self.names
            .get(name)
            .copied()
            .filter(|slot| !self.unstored_targets.contains(slot))
    }

    fn assign(
        &mut self,
        target: ast::Expr<'_>,
        value: Expr,
        output: Option<&mut Vec<Statement>>,
    ) -> Result<(), String> {
        let ast::ExprKind::Name(name) = target.classify() else {
            return Err(error(
                self.source,
                &target,
                "local assignment requires a name",
            ));
        };
        let existing = self.stored_name(name.id());
        let value = if let Some(slot) = existing {
            if self.can_replace_none(slot, name.id(), &value)
                || self.can_bind_stream_delegate(name, slot, value.ty)
            {
                let stores = self.replace_local(name.id(), slot, value.ty, value);
                if let Some(out) = output {
                    out.extend(stores);
                }
                return Ok(());
            }
            if value.ty != self.locals[slot]
                && self.terminal_loop_targets.contains(&target.range())
                && self.local_functions.is_empty()
                && self.named_generators.is_empty()
                && !self.declared_slots.contains_key(&slot)
                && !self.fixed_formals.contains(&slot)
                && value.ty.builtin_scalar_name().is_some()
                && self
                    .coerce(value.clone(), self.locals[slot], &target)
                    .is_err()
            {
                // Publish the new binding and release the previous owner only
                // after a successful pull. No empty exit, handler or finally
                // outside this terminal loop can observe a mixed layout.
                let stores = self.replace_local(name.id(), slot, value.ty, value);
                if let Some(output) = output {
                    output.extend(stores);
                }
                return Ok(());
            }
            // A pulled object replaces the value in the same unannotated Python
            // binding. An empty loop leaves its previous value there.
            if value.ty == Type::Unrepresented
                && self.locals[slot] != Type::Unrepresented
                && !self.declared_slots.contains_key(&slot)
            {
                self.defer_layout_error(&target);
                self.locals[slot] = Type::Unrepresented;
            }
            let expected = self.locals[slot];
            let actual = value.ty;
            self.coerce(value, expected, &target).or_else(|failure| {
                self.widen_inferred_store(target, &target, expected, actual, failure)
            })?
        } else if let Some(partial) = self.types.partial_function(value.ty) {
            // Different partials can share a call signature without sharing a capture frame.
            self.coerce(value, partial.callable, &target)?
        } else if value.ty == Type::Int
            && self
                .types
                .numeric_accumulator(self.module, target.start().to_u32())
        {
            self.coerce(value, self.types.int_or_float(), &target)?
        } else if matches!(value.ty, Type::Str | Type::Class(_))
            && self.optional_handler_store == Some(target.range())
        {
            let optional = self.types.optional(value.ty);
            self.coerce(value, optional, &target)?
        } else if let Some(&nullable) = self.nullable_assignments.get(name.id())
            && (value.ty == Type::None || self.types.payload(nullable) == Some(value.ty))
        {
            self.coerce(value, nullable, &target)?
        } else if value.ty == Type::None
            && !self.module_scope
            // A checked package function has the same local binding rules
            // as a function found in the entry script's search root.
            && self.graph.modules[self.module].is_python_source()
            && let Some(payload) = self
                .graph
                .session
                .inferred_optional_payload(self.module, target)
        {
            self.coerce(value, self.types.optional(payload), &target)?
        } else if value.ty == Type::Str
            && self.graph.modules[self.module].is_python_source()
            && self.graph.session.assigned_text_list(self.module, target)
        {
            let union = self
                .types
                .union(&[Type::Str, self.types.list(Type::Str)])
                .unwrap();
            self.coerce(value, union, &target)?
        } else if let Some(signature) = self.types.method_signature(value.ty) {
            self.coerce(value, signature, &target)?
        } else {
            Self::inferred_stream(value)
        };
        let slot = self.declare_binding(name.id(), value.ty, &target, existing.is_some(), None)?;
        if existing.is_none() {
            self.remember_inferred_owner(slot);
            if self.inference.is_some() && self.defaulted_list(&value) {
                self.defaulted_lists.insert(slot);
            }
        } else if let Some(&declaration) = self.declared_slots.get(&slot) {
            self.declare_container(&value, declaration, &target);
        }
        self.assigned_value(slot, &value);
        if let Some(output) = output {
            output.push(Statement::Assign(slot, value));
        }
        Ok(())
    }

    fn integer_operand(&self, op: ast::Operator, value: Expr, other: Type) -> Expr {
        if matches!(op, ast::Operator::LShift | ast::Operator::RShift) {
            self.integer_value(value)
        } else if matches!(op, ast::Operator::Add | ast::Operator::Sub)
            && matches!(other, Type::Int | Type::Bool)
        {
            powers::integer(value)
        } else {
            value
        }
    }

    fn binary_operation(&mut self, binary: ast::ExprBinOp<'_>) -> Result<Expr, String> {
        if binary.op() == ast::Operator::Mod
            && binary.left().is_string_literal_expr()
            && let ast::ExprKind::Call(call) = binary.right().classify()
            && let ast::ExprKind::Attribute(attr) = call.func().classify()
            && attr.attr().as_str() == "_replace"
            && let Some(name) = attr.value().as_name_expr()
            && let Some(&slot) = self.names.get(name.id())
            && let Some(class) = self.tuple_class(self.locals[slot])
            && self.is_inline_tuple(class)
        {
            let left = self.expr(binary.left())?;
            let receiver = self.expr(attr.value())?;
            let right = self.replacement_arguments(receiver, call)?;
            return self.binary_operands(binary, left, right);
        }
        let (left, right) = if matches!(
            binary.op(),
            ast::Operator::BitOr | ast::Operator::BitAnd | ast::Operator::Sub
        ) {
            let (left, left_key) = self.union_operand(binary.left())?;
            let (right, right_key) = self.union_operand(binary.right())?;
            if let (Some(left_key), Some(right_key)) = (left_key, right_key) {
                self.expect(left_key, right_key, &binary)?;
                return Ok(Expr {
                    ty: self.types.set(left_key),
                    kind: ExprKind::Builtin(
                        match binary.op() {
                            ast::Operator::Sub => Builtin::KeyDifference,
                            ast::Operator::BitAnd => Builtin::KeyIntersection,
                            _ => Builtin::KeyUnion,
                        },
                        vec![left, right],
                    ),
                });
            }
            (left, right)
        } else {
            (self.expr(binary.left())?, self.expr(binary.right())?)
        };
        let type_union = binary.op() == ast::Operator::BitOr
            && matches!(
                (left.ty, right.ty),
                (Type::BuiltinClass, Type::BuiltinClass | Type::None)
                    | (Type::None, Type::BuiltinClass)
            );
        if left.ty == Type::Unrepresented || right.ty == Type::Unrepresented || type_union {
            {
                return Err(self.classified_error(
                    Kind::UnsupportedRepresentation,
                    &binary,
                    "binary operations need concrete operand types",
                ));
            }
        }
        self.binary_operands(binary, left, right)
    }

    fn binary_operands(
        &mut self,
        binary: ast::ExprBinOp<'_>,
        mut left: Expr,
        mut right: Expr,
    ) -> Result<Expr, String> {
        if binary.op() == ast::Operator::Mod
            && left.ty == Type::Str
            && self.types.element(right.ty) == Some(Type::ObjectValue)
            && let Some((pack, _)) = &self.positional_pack
            && binary
                .right()
                .as_name_expr()
                .is_some_and(|name| name.id() == pack)
        {
            return Ok(Expr {
                ty: Type::Str,
                kind: ExprKind::Builtin(Builtin::PercentFormat, vec![left, right]),
            });
        }
        if binary.op() == ast::Operator::Add
            && self.types.is_plain_tuple(left.ty)
            && self.types.is_plain_tuple(right.ty)
            && let (Some(first), Some(second)) =
                (self.types.fields(left.ty), self.types.fields(right.ty))
        {
            // Retain both operands in source order. An empty side can
            // return the existing exact tuple after both evaluations.
            let mut scope = calls::ArgumentScope::default();
            let left = scope.hold(self, left);
            let right = scope.hold(self, right);
            if first.is_empty() || second.is_empty() {
                return Ok(scope.finish(if first.is_empty() { right } else { left }));
            }
            let mut fields = Vec::new();
            for (record, types) in [(left, first), (right, second)] {
                for (index, ty) in types.into_iter().enumerate() {
                    fields.push(Expr {
                        ty,
                        kind: ExprKind::Field(Box::new(record.clone()), index),
                    });
                }
            }
            return Ok(scope.finish(Expr {
                ty: self.types.tuple(fields.iter().map(|v| v.ty).collect()),
                kind: ExprKind::Tuple(fields),
            }));
        }
        if binary.op() == ast::Operator::Add
            && (self.types.payload(left.ty) == Some(Type::Int)
                || self.types.payload(right.ty) == Some(Type::Int))
            && self.types.payload(left.ty).unwrap_or(left.ty) == Type::Int
            && self.types.payload(right.ty).unwrap_or(right.ty) == Type::Int
        {
            return Ok(self.nullable_int_sum(left, right));
        }
        if binary.op() == ast::Operator::Mod
            && left.ty == Type::Calendar(ir::CalendarType::Delta)
            && right.ty == left.ty
        {
            return Err(self.unsupported_builtin("timedelta remainder", &binary));
        }
        if let (Type::Calendar(first), Type::Calendar(second)) = (left.ty, right.ty) {
            if binary.op() == ast::Operator::Sub
                && first == ir::CalendarType::Date
                && second == ir::CalendarType::Date
            {
                return Err(self.unsupported_builtin("date difference", &binary));
            }
            return Ok(calendar::binary(
                first,
                second,
                left,
                right,
                binary,
                self.source,
            )?);
        }
        if binary.op() == ast::Operator::Mod
            && matches!(left.ty, Type::Str | Type::StrLiteral(_))
            && matches!(right.ty, Type::Str | Type::StrLiteral(_))
        {
            left = Self::string_value(left);
            right = Self::string_value(right);
        }
        if binary.op() == ast::Operator::Add
            && left.ty == Type::JsonValue
            && right.ty == Type::JsonValue
        {
            return Ok(json::add(left, right));
        }
        if binary.op() == ast::Operator::Add
            && matches!(left.ty, Type::Str | Type::StrEnum(_) | Type::StrLiteral(_))
            && matches!(right.ty, Type::Str | Type::StrEnum(_) | Type::StrLiteral(_))
        {
            left = Self::string_value(left);
            right = Self::string_value(right);
        }
        if binary.op() == ast::Operator::Div && (left.ty.is_path() || right.ty.is_path()) {
            let value = self.path_join(left, right, &binary)?;
            return Ok(value);
        }
        if binary.op() == ast::Operator::Add && self.types.element(left.ty).is_some() {
            if matches!(&left.kind, ExprKind::List(items) if items.is_empty())
                && self.types.element(right.ty).is_some()
            {
                left.ty = right.ty;
            } else if matches!(&right.kind, ExprKind::List(items) if items.is_empty()) {
                right.ty = left.ty;
            }
        }
        if self.types.is_counter(left.ty) && self.types.is_counter(right.ty) {
            return self.counter_math(binary.op(), left, right, false, &binary);
        }
        let mut result = self.binary_expr(binary.op(), left, right, binary)?;
        self.record_integer_origin(&mut result, binary.range(), binary.left(), binary.right());
        Ok(result)
    }

    fn record_integer_origin(
        &self,
        value: &mut Expr,
        range: TextRange,
        lhs: ast::Expr<'_>,
        rhs: ast::Expr<'_>,
    ) {
        let ExprKind::Binary(op, left, right, origin) = &mut value.kind else {
            return;
        };
        if value.ty != Type::Int
            || left.ty != Type::Int
            || right.ty != Type::Int
            || !op.is_plain_arithmetic()
        {
            return;
        }
        *origin = crate::tir::source(|| {
            let scalar = |expr: ast::Expr<'_>| {
                self.graph
                    .session
                    .scalar_type(self.module, expr)
                    .map(|ty| format!("{ty:?}"))
            };
            let slot = |expr: &Expr| match expr.kind {
                ExprKind::Local(id) => Some(id),
                _ => None,
            };
            crate::tir::SourceOp {
                file: self.source_filename(),
                bytes: [range.start().to_u32(), range.end().to_u32()],
                line: self.source_line(range.start()),
                syntax: self.source[range.to_std_range()].to_owned(),
                operation: crate::tir::Arithmetic::from_binary(*op)
                    .expect("plain integer arithmetic"),
                ty_scalar_queries: [scalar(lhs), scalar(rhs)],
                checked_inputs: [slot(left), slot(right)],
            }
        });
    }

    fn binary_expr<'node>(
        &mut self,
        op: ast::Operator,
        left: Expr,
        right: Expr,
        node: impl Into<ast::SyntaxNode<'node>>,
    ) -> Result<Expr, String> {
        let node = node.into();
        if let Some((class, slot)) = self.classes.binary_slot(left.ty, op, false) {
            return self.record_binary(class, left, right, slot, &node);
        }
        // Builtin scalar arithmetic declines a fixed record. Bind the
        // reflected method with the right receiver, after evaluating the
        // operands once in the original left-to-right order.
        if matches!(left.ty, Type::Int | Type::Float)
            && let Type::Class(class) = right.ty
            && let Some(slot) = match op {
                ast::Operator::Add => Some("__radd__"),
                ast::Operator::Sub => Some("__rsub__"),
                ast::Operator::Mult => Some("__rmul__"),
                _ => None,
            }
            && self.classes.declarations.definitions[class]
                .concrete_methods
                .contains(slot)
        {
            let mut scope = calls::ArgumentScope::default();
            let left = scope.hold(self, left);
            let right = scope.hold(self, right);
            let result = self.record_binary(class, right, left, slot, &node)?;
            scope.clear.reverse();
            return Ok(scope.finish(result));
        }
        if matches!(op, ast::Operator::Add | ast::Operator::Mult)
            && [left.ty, right.ty]
                .into_iter()
                .any(|ty| matches!(ty, Type::Class(id) if self.decimal_class(id)))
        {
            return Err(self.unsupported_builtin("Decimal arithmetic", &node));
        }
        if op == ast::Operator::Mod
            && let Some(formatted) = single_dispatch::format_argument(self.types, &left, &right)
        {
            return Ok(formatted);
        }
        if op == ast::Operator::Mod && left.ty == Type::Bytes {
            return fstrings::bytes_interpolation(left, right).ok_or_else(|| {
                self.unsupported_builtin("bytes percent formatting (expected a literal with one %s or %b and a bytes operand)", &node)
            });
        }
        // An exception is one operand, including a multi-argument
        // exception. Use the same checked formatter as other boxed values.
        let right =
            if op == ast::Operator::Mod && left.ty == Type::Str && right.ty == Type::Exception {
                self.coerce(right, Type::ObjectValue, &node)?
            } else {
                right
            };
        if op == ast::Operator::Mod
            && left.ty == Type::Str
            && (matches!(
                right.ty,
                Type::Int | Type::Str | Type::Float | Type::ObjectValue
            ) || self.types.percent_tuple(right.ty)
                || (matches!(right.ty, Type::Dict(_))
                    && self.types.mapping(right.ty) == Some((Type::Str, Type::ObjectValue))))
        {
            return Ok(Expr {
                ty: Type::Str,
                kind: ExprKind::Builtin(Builtin::PercentFormat, vec![left, right]),
            });
        }
        if op == ast::Operator::Mod
            && left.ty == Type::Str
            && self.types.is_plain_tuple(right.ty)
            && let Some(fields) = self.types.fields(right.ty)
            && fields
                .iter()
                .any(|&ty| matches!(self.types.element(ty), Some(Type::Class(_))))
            && fields
                .iter()
                .all(|&ty| ty.is_format_scalar() || self.types.element(ty).is_some())
            && let Some(methods) = self.field_repr_methods(right.ty, &node)?
        {
            // The formatter receives the complete tuple. Conversions, callbacks
            // and errors run in format order, after argument evaluation.
            self.calls.extend(&methods);
            return Ok(Expr {
                ty: Type::Str,
                kind: ExprKind::Builtin(
                    Builtin::PercentFormatWithMethods(methods),
                    vec![left, right],
                ),
            });
        }
        if op == ast::Operator::Pow {
            if matches!(left.ty, Type::Union(_))
                && left.ty == self.types.int_or_float()
                && right.tagged_integer_literal().is_some_and(|n| n >= 0)
            {
                return self.number_arithmetic(op, left, right, node);
            }
            let (operation, ty) = self.power_operation(&left, &right, false, &node)?;
            if let Some(literal) = powers::constant_integer_power(&left, &right) {
                return Ok(self.graph.policy.literal(literal));
            }
            return Ok(Expr {
                ty,
                kind: ExprKind::Builtin(
                    operation,
                    vec![powers::integer(left), powers::integer(right)],
                ),
            });
        }
        if matches!(op, ast::Operator::Add | ast::Operator::Mult)
            && (matches!(left.ty, Type::Tuple(_) | Type::VarTuple(_))
                || matches!(right.ty, Type::Tuple(_) | Type::VarTuple(_)))
            && let Some(value) = self.tuple_operation(op, &left, &right)
        {
            return Ok(value);
        }
        let left = self.integer_operand(op, left, right.ty);
        let right = self.integer_operand(op, right, left.ty);
        if matches!(
            op,
            ast::Operator::Add | ast::Operator::Sub | ast::Operator::Mult | ast::Operator::Div
        ) && (matches!(left.ty, Type::Union(_)) || matches!(right.ty, Type::Union(_)))
            && [left.ty, right.ty]
                .into_iter()
                .all(|ty| matches!(ty, Type::Int | Type::Float) || ty == self.types.int_or_float())
        {
            return self.number_arithmetic(op, left, right, node);
        }
        if op == ast::Operator::Add
            && (self.types.is_text_bytes_union(left.ty) || self.types.is_text_bytes_union(right.ty))
            && [left.ty, right.ty].into_iter().all(|ty| {
                matches!(ty, Type::Str | Type::Bytes) || self.types.is_text_bytes_union(ty)
            })
        {
            return self.text_addition(left, right, node);
        }
        let (op, ty) = self.binary_op(op, left.ty, right.ty, node)?;
        let value = Expr {
            ty,
            kind: ExprKind::Binary(op, Box::new(left), Box::new(right), None),
        };
        Ok(value)
    }

    fn binary_op<'node>(
        &self,
        op: ast::Operator,
        left: Type,
        right: Type,
        node: impl Into<ast::SyntaxNode<'node>>,
    ) -> Result<(Binary, Type), String> {
        let node = &node.into();
        if op == ast::Operator::BitXor
            && [left, right]
                .into_iter()
                .any(|ty| matches!(ty, Type::Set(_) | Type::FrozenStrings | Type::FrozenInts))
        {
            return Err(self.unsupported_builtin("set binary operator", node));
        }
        let bitwise = match op {
            ast::Operator::BitAnd => Some(Binary::BitAnd),
            ast::Operator::BitOr => Some(Binary::BitOr),
            ast::Operator::BitXor => Some(Binary::BitXor),
            ast::Operator::LShift => Some(Binary::LeftShift),
            ast::Operator::RShift => Some(Binary::RightShift),
            _ => None,
        };
        if let Some(op) = bitwise {
            self.expect(Type::Int, left, node)?;
            self.expect(Type::Int, right, node)?;
            return Ok((self.graph.policy.arithmetic(op, Type::Int), Type::Int));
        }
        if op == ast::Operator::Mult {
            if matches!(left, Type::Deque(_)) || matches!(right, Type::Deque(_)) {
                return Err(self.unsupported_builtin("collections.deque repetition", node));
            }
            if let Some(sequence) = Type::repeated_sequence(left, right) {
                return Ok((Binary::Multiply, self.types.sequence_layout(sequence)));
            }
        }
        if op == ast::Operator::Add {
            if matches!(left, Type::Deque(_)) {
                return Err(self.unsupported_builtin("collections.deque concatenation", node));
            }
            let left = self.types.sequence_layout(left);
            let right = self.types.sequence_layout(right);
            if self.types.element(left).is_some() {
                self.expect(left, right, node)?;
                return Ok((Binary::Add, left));
            }
            if left == right && matches!(left, Type::Str | Type::Bytes) {
                return Ok((Binary::Add, left));
            }
            let optional_str = |ty| self.types.payload(ty) == Some(Type::Str);
            if (optional_str(left) || optional_str(right))
                && [left, right]
                    .into_iter()
                    .all(|ty| matches!(ty, Type::Str | Type::None) || optional_str(ty))
            {
                return Ok((Binary::Add, Type::Str));
            }
        }
        if !matches!(left, Type::Int | Type::Float) || !matches!(right, Type::Int | Type::Float) {
            if op == ast::Operator::Add {
                let lhs = self.type_name(left);
                let rhs = self.type_name(right);
                let message = format!("cannot add `{lhs}` and `{rhs}`");
                let mut diagnostic = match node.classify() {
                    ast::AnyNode::ExprBinOp(binary) => {
                        let mut diagnostic = phase::diagnostic(
                            message,
                            Annotation::primary(self.source.span(&binary.right()))
                                .message(format!("right operand is `{rhs}`")),
                        );
                        diagnostic.annotate(
                            Annotation::secondary(self.source.span(&binary.left()))
                                .message(format!("left operand is `{lhs}`")),
                        );
                        diagnostic
                    }
                    _ => phase::at(self.source.span(node), message),
                };
                if matches!(
                    (left, right),
                    (Type::Str, Type::Int | Type::Float) | (Type::Int | Type::Float, Type::Str)
                ) {
                    diagnostic.help("to concatenate text, convert the number with `str()`");
                }
                return Err(Report::new(diagnostic).into());
            }
            return Err(error(
                self.source,
                node,
                "arithmetic requires int or float operands",
            ));
        }
        let result = if left == Type::Float || right == Type::Float || op == ast::Operator::Div {
            Type::Float
        } else {
            Type::Int
        };
        let op = match op {
            ast::Operator::Add => Binary::Add,
            ast::Operator::Sub => Binary::Subtract,
            ast::Operator::Mult => Binary::Multiply,
            ast::Operator::Div => Binary::Divide,
            ast::Operator::FloorDiv => Binary::FloorDivide,
            ast::Operator::Mod => Binary::Modulo,
            _ => return Err(error(self.source, node, "unsupported numeric operator")),
        };
        Ok((self.graph.policy.arithmetic(op, result), result))
    }

    /// MIME module tables are rebound by init(). Qualified loads and stores
    /// use the same owned state fields as the bundled implementation.
    fn mime_attribute(
        &self,
        attr: ast::ExprAttribute<'_>,
        binding: Option<Binding>,
    ) -> Option<crate::syntax::Expression> {
        let Binding::Module(module) = binding? else {
            return None;
        };
        if !self.graph.modules[module].is_bundled("mimetypes")
            || !matches!(
                attr.attr().as_str(),
                "knownfiles"
                    | "inited"
                    | "suffix_map"
                    | "encodings_map"
                    | "types_map"
                    | "common_types"
            )
        {
            return None;
        }
        let mut b = ast::Builder::for_rewrite();
        let base = b.copy_node(attr.value());
        let state = crate::syntax::member(&mut b, attr.range(), base, "_state");
        let name = b.copy_node(attr.attr());
        let field = b.add(ast::build::ExprAttribute {
            range: attr.range(),
            value: state.into(),
            attr: name,
            ctx: attr.ctx(),
        });
        Some(crate::syntax::Expression::finish(b, field.into()))
    }

    fn in_entry_module(&self) -> bool {
        self.module_scope && self.module == self.graph.entry
    }

    fn expr(&mut self, expression: ast::Expr<'_>) -> Result<Expr, String> {
        let value = self.typed_expr(expression)?;
        if matches!(value.ty, Type::BoolLiteral(_)) {
            return Ok(literals::view(value, Type::Bool));
        }
        if matches!(value.ty, Type::IntLiteral(_)) {
            return Ok(literals::view(value, Type::Int));
        }
        if matches!(value.ty, Type::StrLiteral(_)) {
            return Ok(literals::view(value, Type::Str));
        }
        Ok(value)
    }

    fn unsupported_builtin_callable(&self, expression: ast::Expr<'_>) -> Option<&'static str> {
        let name = expression.as_name_expr()?.id();
        let operation = match name {
            "eval" => "builtins.eval",
            "exec" => "builtins.exec",
            "compile" => "builtins.compile",
            _ => return None,
        };
        self.unshadowed_builtin(expression, name)
            .then_some(operation)
    }

    fn unsupported_comparison(&self, expression: &impl Ranged, left: Type, right: Type) -> Failure {
        if left == Type::Unrepresented || right == Type::Unrepresented {
            self.unsupported_builtin("comparing Python objects", expression)
        } else {
            error(
                self.source,
                expression,
                "unsupported comparison for these types",
            )
        }
    }

    fn describe_missing_member(&self, expression: ast::Expr<'_>, failure: Failure) -> Failure {
        failure.map_message(|message| {
            if let ast::ExprKind::Attribute(attr) = expression.classify()
                && let Some(Binding::Module(id)) = self.resolve(attr.value())
                && self.graph.modules[id].bundled
                && self.resolve(expression).is_none()
            {
                unsupported_module_member(&self.graph.modules[id].name, &attr.attr())
            } else {
                message
            }
        })
    }

    fn unsupported_call(&self, call: ast::ExprCall<'_>) -> Failure {
        let name = match call.func().classify() {
            ast::ExprKind::Name(name) => name.id(),
            ast::ExprKind::Attribute(method) => method.attr().as_str(),
            _ => "indirect call",
        };
        self.describe_missing_member(call.func(), self.unsupported_builtin(name, &call))
    }

    fn unsupported_builtin(&self, name: &str, node: &impl Ranged) -> Failure {
        if matches!(name, "builtins.eval" | "builtins.exec" | "builtins.compile") {
            return error(
                self.source,
                node,
                &format!("{name} cannot execute Python source at runtime"),
            )
            .help("define the operations as Python functions and select one by name");
        }
        let diagnostic = self.classified_error(
            Kind::UnsupportedRepresentation,
            node,
            &format!("{name} has no fixed native implementation for these operands"),
        );
        let help = match name {
            "list.index" => "Search explicitly with enumerate() and compare each element",
            "local function argument binding" => {
                "Annotate the nested function's parameters and return type"
            }
            "inferred argument storage" => {
                "Pass one concrete type or split the function by argument type"
            }
            "locals" | "globals" | "vars" | "sys._getframe" => {
                "Pass the required values as explicit arguments"
            }
            "set" => "Use a typed set, for example values: set[int] = set()",
            "conditional result storage" => "Return the same type from both branches",
            _ => return diagnostic,
        };
        diagnostic.help(help)
    }

    fn unsupported_descriptor(&self, expression: ast::Expr<'_>) -> Option<&'static str> {
        use ty_python_semantic::types::KnownClass;

        if let ast::ExprKind::Attribute(attribute) = expression.classify()
            && attribute.attr().as_str() == "__hash__"
            && self
                .graph
                .session
                .is_known_class(self.module, attribute.value(), KnownClass::Str)
        {
            return Some("str.__hash__");
        }
        if let ast::ExprKind::Attribute(attribute) = expression.classify()
            && let Some((method, class, ty)) = match attribute.attr().as_str() {
                "isprintable" => Some(("str.isprintable", KnownClass::Str, Type::Str)),
                "partition" => Some(("bytes.partition", KnownClass::Bytes, Type::Bytes)),
                "rjust" => Some(("bytes.rjust", KnownClass::Bytes, Type::Bytes)),
                _ => None,
            }
            && (self
                .graph
                .session
                .is_known_class(self.module, attribute.value(), class)
                || self
                    .graph
                    .session
                    .scalar_type(self.module, attribute.value())
                    == Some(ty))
        {
            return Some(method);
        }
        self.graph.regex_pattern_method(self.module, expression)
    }

    fn typed_expr(&mut self, expression: ast::Expr<'_>) -> Result<Expr, String> {
        // Nested calls and comparisons reenter lowering with the outer
        // expression's temporaries still live. In debug builds the
        // general expression and call frames each exceed 128 KiB.
        stacker::maybe_grow(768 * 1024, 4 * 1024 * 1024, || {
            match self.lower_expression(expression) {
                Err(failure) if self.missing_operation(&failure) => Ok(Expr::unrepresented()),
                result => result,
            }
        })
    }

    fn lower_expression(&mut self, expression: ast::Expr<'_>) -> Result<Expr, String> {
        if let ast::ExprKind::Attribute(attr) = expression.classify()
            && matches!(attr.attr().as_str(), "real" | "imag")
            && self.complex_source(attr.value())
        {
            return self.complex_read(
                attr.value(),
                Some(usize::from(attr.attr().as_str() == "imag")),
            );
        }
        if matches!(
            expression.classify(),
            ast::ExprKind::ListComp(_) | ast::ExprKind::SetComp(_) | ast::ExprKind::DictComp(_)
        ) {
            return self.comprehension(expression, None);
        }

        self.fixed_expr(expression)
    }

    fn inferred_list(
        &mut self,
        list: ast::ExprList<'_>,
        allow_mixed: bool,
    ) -> Result<Expr, String> {
        if list
            .elts()
            .iter()
            .any(|value| matches!(value.classify(), ast::ExprKind::Starred(_)))
        {
            return self.expanded_sequence(list.elts(), None, false, &list);
        }
        let mut values = list
            .elts()
            .iter()
            .map(|at| self.expr(at).map(Self::inferred_stream))
            .collect::<StdResult<Vec<_>, _>>()?;
        let shared = self
            .classes
            .declarations
            .shared_record_view(&values)
            .or_else(|| {
                // Match an annotated list[T | None] regardless of display order.
                // Only add presence to an existing invariant payload. Nested
                // mutable containers must not change their element type here.
                if !values
                    .iter()
                    .any(|v| matches!(v.ty, Type::None | Type::Optional(_)))
                {
                    return None;
                }
                let ty = values.iter().find(|v| v.ty != Type::None)?.ty;
                let payload = self.types.payload(ty).unwrap_or(ty);
                if matches!(payload, Type::Unrepresented | Type::ObjectValue)
                    || !values.iter().all(|item| {
                        item.ty == Type::None
                            || self.types.payload(item.ty).unwrap_or(item.ty) == payload
                    })
                {
                    return None;
                }
                Some(self.types.optional(payload))
            });
        let mut element = values.first().map_or(Type::Int, |item| item.ty);
        let mut mixed = false;
        for (item, value) in values.iter().zip(list.elts()) {
            if shared.is_some() {
                break;
            }
            if allow_mixed
                && matches!(element, Type::Int | Type::Str)
                && matches!(item.ty, Type::Int | Type::Str)
            {
                mixed |= item.ty != element;
            } else if element != item.ty && element != Type::Unrepresented {
                // Retain mixed element evidence when the list is later consumed
                // through a binding, just as for an inferred append.
                self.unrepresented.borrow_mut().get_or_insert_with(|| {
                    let mut diagnostic = phase::diagnostic(
                        "incompatible list elements",
                        Annotation::primary(self.source.span(&value))
                            .message(format!("this element is `{}`", self.type_name(item.ty))),
                    );
                    diagnostic.annotate(
                        Annotation::secondary(self.source.span(&list.elts().at(0)))
                            .message(format!("first element is `{}`", self.type_name(element))),
                    );
                    diagnostic.help(
                        "use one type for all elements, or use a tuple for a fixed set of values",
                    );
                    Report::new(diagnostic)
                        .classified(Kind::UnsupportedRepresentation)
                        .into()
                });
                element = Type::ObjectValue;
                mixed = false;
            }
        }
        if mixed || shared.is_some() {
            element = shared.unwrap_or_else(|| self.types.string_or_int());
            values = values
                .into_iter()
                .zip(list.elts())
                .map(|(item, at)| self.coerce(item, element, &at))
                .collect::<StdResult<_, _>>()?;
        }
        Ok(Expr {
            ty: self.types.list(element),
            kind: ExprKind::List(values),
        })
    }

    fn fixed_expr(&mut self, expression: ast::Expr<'_>) -> Result<Expr, String> {
        if let Some(method) = self.unsupported_descriptor(expression) {
            return Err(self.unsupported_builtin(method, &expression));
        }
        let base_binding = expression
            .as_attribute_expr()
            .and_then(|attr| self.resolve(attr.value()));
        if let ast::ExprKind::Attribute(attribute) = expression.classify()
            && let Some(field) = self.mime_attribute(attribute, base_binding)
        {
            return self.typed_expr(field.node());
        }
        if let Some(name) = self.unbound_assert_root(expression) {
            return self.omitted_assert_read(name, None, expression);
        }
        // Calls and binary operators recursively check their operands. Keep
        // the large general expression frame off both paths in debug builds.
        match expression.classify() {
            ast::ExprKind::Name(name) if self.shadowing_locals.contains(name.id()) => {
                self.read_name_slot(expression, name.id(), self.names[name.id()])
            }
            ast::ExprKind::Name(_) if let Some(value) = self.class_local_value(expression) => value,
            ast::ExprKind::Call(call) => {
                let mut result = self.call(call)?;
                let constructor = matches!(result.kind, ExprKind::Construct { .. });
                if let ExprKind::Call(_, args)
                | ExprKind::Invoke { args, .. }
                | ExprKind::Construct { args, .. } = &mut result.kind
                {
                    // A conversion can return an unchanged, already positioned operand.
                    let origin = match args.site {
                        ir::CallSite::Written(range, end) => {
                            self.fixed_origin(range, Some((end, b'(')))
                        }
                        ir::CallSite::None if !constructor => self.call_origin(call),
                        _ => return Ok(result),
                    };
                    args.site = ir::CallSite::Fixed(origin);
                }
                Ok(result)
            }
            ast::ExprKind::BinOp(binary) => self.binary_operation(binary),
            _ => self.non_call_expr(expression, base_binding),
        }
    }

    /// Suggest only an unambiguous single edit to a name already assigned in this scope.
    fn similar_local(&self, name: &str) -> Option<&str> {
        if name.chars().count() < 3 {
            return None;
        }
        let mut candidates = self.names.iter().filter_map(|(candidate, slot)| {
            if !self.assigned.contains(slot) {
                return None;
            }
            let mut a = name.chars();
            let mut b = candidate.chars();
            loop {
                let (x, y) = (a.next(), b.next());
                if x != y {
                    let edit = a.as_str() == b.as_str()
                        || a.as_str().strip_prefix(|c| Some(c) == y) == Some(b.as_str())
                        || b.as_str().strip_prefix(|c| Some(c) == x) == Some(a.as_str())
                        || (a.next() == y && b.next() == x && a.as_str() == b.as_str());
                    return edit.then_some(candidate.as_str());
                }
                x?;
            }
        });
        let first = candidates.next()?;
        candidates.next().is_none().then_some(first)
    }

    fn read_name_slot(
        &mut self,
        expression: ast::Expr<'_>,
        name: &str,
        slot: usize,
    ) -> Result<Expr, String> {
        if self.locals[slot] == Type::PrivateComplex {
            return Err(self.unsupported_builtin("escaping a private complex value", &expression));
        }
        if self.reachable && !self.assigned.contains(&slot) {
            if let Some(&flag) = self.bound_flags.get(name) {
                // A checked read now refers to this particular slot and flag.
                // A later write (including on a back edge) must use that slot.
                self.unstored_targets.remove(&slot);
                self.graph
                    .checked_unbound_local_read(self.module, expression.range());
                let origin = self.fixed_origin(expression.range(), None);
                return Ok(self.checked_bound_read(slot, flag, name, origin));
            }
            return Err(error(
                self.source,
                &expression,
                "local may be uninitialized on this path",
            ));
        }
        let value = self.container_read(self.read_local(slot), &expression)?;

        Ok(value)
    }

    fn check_module_member(
        &self,
        expression: ast::Expr<'_>,
        binding: Option<Binding>,
        receiver: impl FnOnce(ast::Expr<'_>) -> Option<Binding>,
    ) -> Result<(), String> {
        if binding.is_none()
            && self.inference.is_none()
            && self.graph.modules[self.module].is_program_source()
            && let ast::ExprKind::Attribute(attribute) = expression.classify()
            && let ast::ExprKind::Name(module) = attribute.value().classify()
            && let Some(Binding::IntrinsicModule(target)) = receiver(attribute.value())
            && !(target == crate::modules::IntrinsicModule::Importlib
                && matches!(attribute.attr().as_str(), "machinery" | "metadata" | "util"))
            && self
                .graph
                .session
                .missing_module_member(self.module, expression, attribute)
        {
            return Err(error(
                self.source,
                &expression,
                &unsupported_module_member(module.id(), &attribute.attr()),
            ));
        }
        Ok(())
    }

    /// Keep the large general frame off recursive left- and right-hand arithmetic.
    fn non_call_expr(
        &mut self,
        expression: ast::Expr<'_>,
        base_binding: Option<Binding>,
    ) -> Result<Expr, String> {
        if let Some(name) = self.unsupported_builtin_callable(expression) {
            return Err(self.unsupported_builtin(name, &expression));
        }
        if self.unshadowed_builtin(expression, "len") {
            return Ok(self.builtin_len());
        }
        let binding = self.resolve(expression);
        if binding == Some(Binding::Intrinsic(Intrinsic::FutureFeature)) {
            return Err(self.classified_error(
                Kind::UnsupportedRepresentation,
                &expression,
                "the __future__ feature object has no native representation",
            ));
        }
        if binding == Some(Binding::Intrinsic(Intrinsic::AttrGetter)) {
            return Err(self.runtime_attrgetter(&expression));
        }
        if binding == Some(Binding::Intrinsic(Intrinsic::PopenActive)) {
            return Ok(Expr {
                ty: self.types.list(Type::ActivePopen),
                kind: ExprKind::Builtin(
                    Builtin::process(ir::ProcessOperation::PopenActive),
                    Vec::new(),
                ),
            });
        }
        if typing::is_dummy(self.graph, binding) {
            return Ok(typing::dummy());
        }

        if let Some(name) = Self::collection_class_name(binding)
            && !self.local_collection_root(expression)
        {
            return Ok(annotations::class_value(name));
        }
        self.check_module_member(expression, binding, |_| base_binding)?;
        if let ast::ExprKind::Attribute(attr) = expression.classify()
            && let Some(Binding::Intrinsic(Intrinsic::AnnotationFormat(number))) = base_binding
        {
            match attr.attr().as_str() {
                "value" => return Ok(Expr::integer(number)),
                "name" => {
                    return Ok(unpacking::string(
                        ["VALUE", "VALUE_WITH_FAKE_GLOBALS", "FORWARDREF", "STRING"]
                            [(number - 1) as usize],
                    ));
                }
                _ => {}
            }
        }
        let selector = match binding {
            Some(Binding::Intrinsic(Intrinsic::PopenSelector)) => Some(None),
            Some(Binding::Intrinsic(Intrinsic::SelectorClass(select))) => Some(Some(select)),
            Some(binding @ Binding::Definition(def))
                if self.graph.modules[def.module].is_bundled("selectors")
                    && self.graph.modules[def.module].bindings.get("PollSelector")
                        == Some(&binding) =>
            {
                // As a value this class selects the poll backend for Popen. Calls
                // still construct the bundled PollSelector with its own fd map.
                Some(Some(false))
            }
            _ => None,
        };
        if let Some(mode) = selector {
            return Ok(Expr {
                ty: Type::ProcessSelectorClass,
                kind: ExprKind::Builtin(
                    Builtin::process(ir::ProcessOperation::SelectorClass(mode)),
                    Vec::new(),
                ),
            });
        }
        if let Some(Binding::Intrinsic(Intrinsic::Declaration(symbol))) = binding {
            return Err(error(
                self.source,
                &expression,
                &format!("no native implementation for {symbol}"),
            ));
        }
        if let ast::ExprKind::Attribute(attr) = expression.classify()
            && let Some(value) = self.calendar_class_attribute(attr, base_binding)?
        {
            return Ok(value);
        }
        if let Some(target) = binding {
            // Calls to the sealed compile intrinsic have their own checked operands.
            // Taking the callable, flag object, or module itself requires its live namespace.
            if matches!(
                target,
                Binding::IntrinsicModule(crate::modules::IntrinsicModule::Re)
                    | Binding::Intrinsic(Intrinsic::RegexCompile | Intrinsic::RegexMultiline)
            ) {
                return Err(self.unsupported_builtin("the re module binding", &expression));
            }
            if target == Binding::Intrinsic(Intrinsic::CalendarUtc) {
                return Ok(calendar::utc());
            }
            if matches!(target, Binding::Module(_) | Binding::IntrinsicModule(_))
                && let Some(module) = self.module_docs(target, &expression)?
            {
                return Ok(module);
            }
            if let Binding::Module(id) = target {
                return self.source_module_value(id, expression);
            }
            if let Some(value) = self.errno_value(target, expression) {
                return Ok(value);
            }
        }
        if let Some(Binding::Intrinsic(Intrinsic::SocketConstant(name))) = binding {
            return Ok(socket::constant(name));
        }
        if let Some(Binding::Intrinsic(
            Intrinsic::LogLevel(level)
            | Intrinsic::IntConstant(level)
            | Intrinsic::AnnotationFormat(level),
        )) = binding
        {
            return Ok(Expr::integer(level));
        }
        if let Some(field) = expression.as_attribute_expr()
            && let Some(prefix) = cache_paths::config(field, binding, || base_binding)
        {
            return Ok(cache_paths::op(
                ir::CachePathOperation::Get(prefix),
                self.types.optional(Type::Str),
                vec![],
            ));
        }
        self.reject_class_receiver_value(expression)?;
        if let Some(name) = expression.as_name_expr()
            && let Some(binding) = self.local_functions.get(name.id())
        {
            if let Some(slot) = binding.value_slot {
                return Ok(self.local(slot));
            }
            if binding.is_bound() {
                // A value read needs the callable created by this execution of def,
                // including its particular closure and its Python identity.
                let failure = self.unsupported_builtin("a local function value", &expression);
                if self.missing_operation(&failure) {
                    return Ok(Expr::unrepresented());
                }
                return Err(failure);
            }
            return Err(error(
                self.source,
                &expression,
                "local functions require a direct call or a noncapturing map/filter callback",
            ));
        }
        if let Some(Binding::Definition(definition)) = binding
            && let Some(signature) = self.functions.get(&definition)
        {
            return self.callable_value(signature, None, None, &expression);
        }
        if let Some(Binding::Intrinsic(
            op @ (Intrinsic::Copy(_) | Intrinsic::RmTree | Intrinsic::Move | Intrinsic::DestInSrc),
        )) = binding
        {
            return self.shutil_function_value(op, None, expression);
        }
        match binding {
            Some(Binding::Value(definition)) => {
                let value = self.read_module_value(definition, None, &expression)?;

                return Ok(value);
            }
            Some(Binding::MemberValue(definition, member)) => {
                return self.read_module_value(definition, Some(member), &expression);
            }
            _ => {}
        }
        if let ast::ExprKind::Attribute(attr) = expression.classify()
            && attr.attr().as_str() == "avoids_symlink_attacks"
            && base_binding == Some(Binding::Intrinsic(Intrinsic::RmTree))
        {
            return Ok(Expr::boolean(true));
        }
        if let Some(Binding::Intrinsic(Intrinsic::AccessMode(mode))) = binding {
            return Ok(Expr::integer(mode));
        }
        if let Some(mapping) = source_modules::entry_key(expression)
            && self.resolve(mapping) == Some(Binding::Intrinsic(Intrinsic::SysModules))
        {
            return self.source_module_value(self.graph.entry, expression);
        }
        if let Some(Binding::Intrinsic(symbol @ (Intrinsic::Argv | Intrinsic::OrigArgv))) = binding
        {
            return Ok(Expr {
                ty: self.types.list(Type::Str),
                kind: ExprKind::Builtin(
                    if symbol == Intrinsic::Argv {
                        Builtin::SysArgv
                    } else {
                        Builtin::SysOrigArgv
                    },
                    Vec::new(),
                ),
            });
        }
        if binding == Some(Binding::RuntimeClass) {
            return Err(self.unsupported_builtin("a class defined in a module guard", &expression));
        }
        if binding == Some(Binding::ConditionalValue) {
            return Err(self.unsupported_builtin("a value selected by a module guard", &expression));
        }
        if let Some(Binding::Intrinsic(symbol)) = binding {
            if let Some((flags, executable)) = &self.graph.command_startup {
                match symbol {
                    Intrinsic::SysExecutable => return Ok(unpacking::string(executable.clone())),
                    Intrinsic::SysPrefix
                    | Intrinsic::SysBasePrefix
                    | Intrinsic::SysBaseExecutable => {
                        return self.installation_path(symbol, &expression);
                    }
                    Intrinsic::SysDontWriteBytecode => {
                        return Ok(Expr::boolean(flags.dont_write_bytecode));
                    }
                    _ => {}
                }
            }
            match symbol {
                Intrinsic::GetEnv if cfg!(unix) && self.graph.command_startup.is_some() => {
                    return Err(self.unsupported_builtin("os.getenv", &expression));
                }
                Intrinsic::UrlSplit => {
                    return Err(self.unsupported_builtin("urllib.parse.urlsplit", &expression));
                }
                Intrinsic::CodecGetWriter => {
                    return Err(self.unsupported_builtin("codecs.getwriter", &expression));
                }
                Intrinsic::Popen | Intrinsic::CompletedProcess if cfg!(unix) => {
                    return Err(self.unsupported_builtin("subprocess process class", &expression));
                }
                Intrinsic::SplitResult { .. } => {
                    return Err(self.unsupported_builtin("urllib.parse result class", &expression));
                }
                Intrinsic::Fd(ir::FdOperation::Chdir) => {
                    return Err(self.unsupported_builtin("posix.chdir", &expression));
                }
                Intrinsic::TracebackFormatter(name) => {
                    return Err(self.unsupported_builtin(name, &expression));
                }
                // Calls and specialized class attributes have already been handled.
                // A first-class datetime type needs its actual Python object.
                Intrinsic::Calendar(_) | Intrinsic::ClockTime
                    if ast::name::UnqualifiedName::from_expr(expression)
                        .is_some_and(|name| !self.names.contains_key(name.segments()[0])) =>
                {
                    return Err(self.unsupported_builtin("datetime class value", &expression));
                }
                Intrinsic::Callable => {
                    return Err(self.unsupported_builtin("the Callable object", &expression));
                }
                Intrinsic::NamedHash(
                    "blake2b" | "blake2s" | "sha3_224" | "sha3_256" | "sha3_384" | "sha3_512"
                    | "shake_128" | "shake_256",
                ) => {
                    return Err(self.classified_error(
                        Kind::UnsupportedRepresentation,
                        &expression,
                        "a hash constructor used as a type requires native object dispatch",
                    ));
                }
                Intrinsic::TotalOrdering => {
                    return Err(self
                        .unsupported_builtin("functools.total_ordering as a value", &expression));
                }
                Intrinsic::CachedProperty => {
                    return Err(self.unsupported_builtin("functools.cached_property", &expression));
                }
                Intrinsic::Base64Decode => {
                    return Err(self.unsupported_builtin("base64.b64decode", &expression));
                }
                Intrinsic::MathPerm => {
                    return Err(error(
                        self.source,
                        &expression,
                        "checked math.perm requires a direct call",
                    ));
                }
                Intrinsic::Named("math.sumprod") => {
                    return Err(error(
                        self.source,
                        &expression,
                        "checked math.sumprod requires a direct call",
                    ));
                }
                Intrinsic::Named("operator.is_" | "operator.is_not") => {
                    return Err(error(
                        self.source,
                        &expression,
                        "checked operator identity functions require a direct call",
                    ));
                }
                Intrinsic::Named(name) => {
                    if let Some(value) = math::constant(name) {
                        return Ok(value);
                    }
                    return Err(self.unsupported_builtin(name, &expression));
                }
                Intrinsic::Fd(ir::FdOperation::TcGetPgrp) => {
                    return Err(self.unsupported_builtin("posix.tcgetpgrp", &expression));
                }
                Intrinsic::Fd(ir::FdOperation::TcSetPgrp) => {
                    return Err(self.unsupported_builtin("posix.tcsetpgrp", &expression));
                }
                Intrinsic::Fnmatch(ir::FnmatchOperation::Match { normcase }) => {
                    return Ok(fnmatch::function(self.types, normcase));
                }
                Intrinsic::OperatorCall => {
                    return Err(error(
                        self.source,
                        &expression,
                        "checked operator.call requires a direct call",
                    ));
                }
                Intrinsic::OperatorNot => {
                    return Err(error(
                        self.source,
                        &expression,
                        "checked operator.not_ requires a direct call",
                    ));
                }
                Intrinsic::BuiltinsHex => {
                    return Err(self.unsupported_builtin("builtins.hex", &expression));
                }
                Intrinsic::BuiltinsLen => return Ok(self.builtin_len()),
                Intrinsic::CodecBom(bytes) => {
                    return Ok(Expr {
                        ty: Type::Bytes,
                        kind: ExprKind::Bytes(bytes.to_vec()),
                    });
                }
                Intrinsic::CodecNativeBom(little, big) => {
                    let bytes = |mark: &[u8]| {
                        Box::new(Expr {
                            ty: Type::Bytes,
                            kind: ExprKind::Bytes(mark.to_vec()),
                        })
                    };
                    let test = Expr {
                        ty: Type::Bool,
                        kind: ExprKind::Builtin(Builtin::TargetLittleEndian, vec![]),
                    };
                    return Ok(Expr {
                        ty: Type::Bytes,
                        kind: ExprKind::Conditional(Box::new(test), bytes(little), bytes(big)),
                    });
                }
                // Specialized lookups and mutations are handled at their call sites.
                // When the mapping itself escapes, preserve its identity and live views.
                Intrinsic::Environ | Intrinsic::EnvironBytes => {
                    return Err(self.unsupported_builtin("environment mapping", &expression));
                }
                Intrinsic::Stdin => {
                    return Ok(Expr {
                        ty: Type::TextIO,
                        kind: ExprKind::Builtin(Builtin::SysStdin, vec![]),
                    });
                }
                Intrinsic::Stdout => return Ok(self.stdout_value()),
                Intrinsic::OriginalStdout | Intrinsic::Stderr => {
                    return Ok(Expr {
                        ty: Type::TextIO,
                        kind: ExprKind::Builtin(
                            Builtin::SysOriginalOutput {
                                stderr: symbol == Intrinsic::Stderr,
                            },
                            vec![],
                        ),
                    });
                }
                Intrinsic::BuiltinsLast => {
                    return Ok(Expr {
                        ty: Type::ObjectValue,
                        kind: ExprKind::Builtin(Builtin::BuiltinsLast, vec![]),
                    });
                }
                Intrinsic::JsonLoads => return self.json_load_callable(None, None, &expression),
                Intrinsic::DescriptorConstant(name) => {
                    return Ok(Expr {
                        ty: Type::Int,
                        kind: ExprKind::Builtin(
                            Builtin::process(ir::ProcessOperation::DescriptorConstant(name)),
                            vec![],
                        ),
                    });
                }
                Intrinsic::HashAlgorithms { guaranteed } => {
                    return Ok(Expr {
                        ty: self.types.set(Type::Str),
                        kind: ExprKind::Builtin(Builtin::HashAlgorithms { guaranteed }, vec![]),
                    });
                }
                Intrinsic::Linecache(ir::LinecacheOperation::Cache) => {
                    return Ok(self.linecache_mapping());
                }
                Intrinsic::InspectSentinel => return Ok(inspect::sentinel()),
                Intrinsic::Placeholder(kind) => return Ok(partials::singleton(kind)),
                Intrinsic::WrapperAttributes(fields) => {
                    return Ok(functools::wrapper_attributes(fields, self.types));
                }
                Intrinsic::OsPathsep { posix: true } => return Ok(unpacking::string(":")),
                Intrinsic::OsSeparator { alternate, posix } => {
                    if posix {
                        return Ok(if alternate {
                            Expr::none()
                        } else {
                            unpacking::string("/")
                        });
                    }
                    return Ok(Expr {
                        ty: if alternate {
                            self.types.optional(Type::Str)
                        } else {
                            Type::Str
                        },
                        kind: ExprKind::Builtin(Builtin::OsSeparator { alternate }, vec![]),
                    });
                }
                Intrinsic::ExtensionSuffixes => {
                    let suffixes = imre_ast::NATIVE_ARCHIVE_EXTENSIONS
                        .map(|ext| unpacking::string(format!(".{ext}")));
                    return Ok(Expr {
                        ty: self
                            .types
                            .static_strings("importlib.machinery.EXTENSION_SUFFIXES"),
                        kind: ExprKind::List(suffixes.into()),
                    });
                }
                config @ (Intrinsic::StartupFilesystemRoots
                | Intrinsic::ModuleSuffixes
                | Intrinsic::SysPath) => {
                    let values: Vec<Expr> = if config == Intrinsic::ModuleSuffixes {
                        imre_ast::module_suffixes()
                            .into_iter()
                            .map(unpacking::string)
                            .collect()
                    } else {
                        let command_cwd = config == Intrinsic::SysPath
                            && self.graph.virtual_command
                            && self
                                .graph
                                .command_startup
                                .as_ref()
                                .is_some_and(|(flags, _)| !flags.safe_path);
                        self.graph
                            .filesystem_roots
                            .iter()
                            .enumerate()
                            .map(|(index, root)| {
                                if command_cwd && index == self.graph.command_path_count {
                                    return Ok(unpacking::string(""));
                                }
                                let path = root.to_str().ok_or_else(|| {
                                    error(self.source, &expression, "filesystem roots must be valid UTF-8 for checked discovery")
                                })?;
                                Ok(unpacking::string(path))
                            })
                            .collect::<Result<_, String>>()?
                    };
                    if config == Intrinsic::SysPath {
                        return Ok(Expr {
                            ty: self.types.static_strings("sys.path"),
                            kind: ExprKind::List(values),
                        });
                    }
                    let tuple = Expr {
                        ty: self.types.tuple(vec![Type::Str; values.len()]),
                        kind: ExprKind::Tuple(values),
                    };
                    return self.coerce(tuple, self.types.var_tuple(Type::Str), &expression);
                }
                Intrinsic::StringConstant(value) => return Ok(unpacking::string(value)),
                // Resolve through the original import, including aliases. A local
                // object with the same attribute still needs a normal read.
                Intrinsic::TypeChecking if self.has_static_namespace_root(expression) => {
                    return Ok(Expr::boolean(false));
                }
                Intrinsic::BoolConstant(value) => return Ok(Expr::boolean(value)),
                Intrinsic::LogRecordFlag(mask) => {
                    return Ok(logging_records::op(
                        ir::LogRecordOperation::Flag,
                        Type::Bool,
                        vec![Expr::integer(mask)],
                    ));
                }
                Intrinsic::LogRoot => return Ok(self.root_logger()),
                Intrinsic::LevelMap { names } => return Ok(self.logging_level_map(names)),
                Intrinsic::SysBuiltinModuleNames if self.has_static_namespace_root(expression) => {
                    return Ok(Expr {
                        ty: self.types.var_tuple(Type::Str),
                        kind: ExprKind::Builtin(Builtin::SysBuiltinModuleNames, vec![]),
                    });
                }
                Intrinsic::SysStdlibModuleNames => {
                    return Ok(Expr {
                        ty: Type::FrozenStrings,
                        kind: ExprKind::Builtin(Builtin::SysStdlibModuleNames, vec![]),
                    });
                }
                Intrinsic::SysImplementation => {
                    return Ok(Expr {
                        ty: Type::SysImplementation,
                        kind: ExprKind::Builtin(Builtin::SysImplementation, vec![]),
                    });
                }
                Intrinsic::SysMaxSize => {
                    return Ok(Expr {
                        ty: Type::Int,
                        kind: ExprKind::Builtin(Builtin::SysMaxSize, Vec::new()),
                    });
                }
                Intrinsic::SysVersionInfo => return Ok(self.sys_version_info(false)),
                Intrinsic::SysThreadInfo => return Ok(self.sys_thread_info()),
                Intrinsic::SysHexversion => {
                    return Ok(Expr::integer(crate::version::hex(
                        crate::version::components(false),
                    )));
                }
                Intrinsic::SysVersion => {
                    let [major, minor, micro] = crate::version::components(false);
                    return Ok(unpacking::string(format!(
                        "{major}.{minor}.{micro} (Imre {})",
                        env!("CARGO_PKG_VERSION")
                    )));
                }
                Intrinsic::SysExecutable
                | Intrinsic::SysPlatform
                | Intrinsic::OsName
                | Intrinsic::OsLinesep
                | Intrinsic::OsPathsep { posix: false } => {
                    let operation = match symbol {
                        Intrinsic::SysExecutable => {
                            Builtin::process(ir::ProcessOperation::Executable)
                        }
                        Intrinsic::OsName => Builtin::OsName,
                        Intrinsic::OsLinesep => Builtin::OsLinesep,
                        Intrinsic::OsPathsep { .. } => Builtin::OsPathsep,
                        _ => Builtin::SysPlatform,
                    };
                    return Ok(Expr {
                        ty: Type::Str,
                        kind: ExprKind::Builtin(operation, Vec::new()),
                    });
                }
                _ => {}
            }
        }
        if let Some(literal) = literals::unsigned_scalar(expression, self.source)? {
            return Ok(self.graph.policy.literal(literal));
        }
        let (ty, kind) = match expression.classify() {
            ast::ExprKind::NumberLiteral(_) if self.graph.command_startup.is_some() => {
                return Err(self.unsupported_builtin("complex literal", &expression));
            }
            ast::ExprKind::NumberLiteral(_) => {
                return Err(error(
                    self.source,
                    &expression,
                    "complex numeric literals are unsupported",
                ));
            }
            ast::ExprKind::FString(value) => return self.fstring(value),
            ast::ExprKind::TString(_) => {
                return Err(self.unsupported_builtin("template literal", &expression));
            }
            ast::ExprKind::Lambda(lambda) => return self.lambda_value(lambda, None, None),
            ast::ExprKind::Named(value) => return self.named_expression(value, None),
            ast::ExprKind::If(value) => return self.conditional(value, None, None),
            ast::ExprKind::Name(name)
                if let Some(value) = debug_operand(name, self.graph.python_optimization()) =>
            {
                (Type::Bool, value)
            }
            ast::ExprKind::Name(name)
                if name.id() == "__file__"
                    && self.module == self.graph.entry
                    && self.graph.virtual_command =>
            {
                let exception = Expr {
                    ty: Type::Exception,
                    kind: ExprKind::Exception {
                        kind: exception_kind("NameError").unwrap(),
                        message: Some(Box::new(unpacking::string(
                            "name '__file__' is not defined",
                        ))),
                    },
                };
                (
                    Type::Str,
                    ExprKind::Builtin(Builtin::RaiseException, vec![exception]),
                )
            }
            ast::ExprKind::Name(name) if name.id() == "__file__" => (
                Type::Str,
                ExprKind::Str(
                    self.graph
                        .module_filename(self.module)
                        .to_string_lossy()
                        .into_owned(),
                ),
            ),
            ast::ExprKind::Name(name)
                if name.id() == "__package__"
                    && !self.names.contains_key("__package__")
                    && binding.is_none()
                    && self.graph.reads_implicit(self.module, expression) =>
            {
                match self.graph.module_package(self.module) {
                    Some(package) => (Type::Str, ExprKind::Str(package.to_owned())),
                    None => (Type::None, ExprKind::None),
                }
            }
            ast::ExprKind::Name(name)
                if name.id() == "__name__" && !self.names.contains_key("__name__") =>
            {
                let name = if self.module == self.graph.entry {
                    "__main__"
                } else {
                    &self.graph.modules[self.module].name
                };
                (Type::Str, ExprKind::Str(name.to_owned()))
            }
            ast::ExprKind::Name(name) => {
                let Some(&slot) = self.names.get(name.id()) else {
                    let name = name.id();
                    if self.named_generators.contains(expression) {
                        return Err(error(
                            self.source,
                            &expression,
                            "a private generator cannot be passed to an ordinary function",
                        ));
                    }
                    if binding.is_none() {
                        if self.graph.needs_global_slot(self.module, expression, name) {
                            if let Some(write) =
                                self.graph.session.local_only_store(self.module, name, 0)
                            {
                                return Err(self
                                    .unsupported_global_target(name, &write)
                                    .classify(Kind::UnsupportedRepresentation));
                            }
                            return Err(self.classified_error(
                                Kind::UnsupportedRepresentation,
                                &expression,
                                &format!("cannot determine an initial value for global {name:?}. Initialize it with a top-level `{name} = ...` assignment"),
                            ));
                        }
                        if name == "__doc__" && self.graph.reads_implicit(self.module, expression) {
                            return Ok(Expr::none());
                        }
                        if let Some(value) = annotations::builtin_type(name) {
                            self.require_builtin(expression, name)?;
                            return Ok(value);
                        }
                    }
                    if self.comprehension_targets.contains(name) {
                        return Err(error(
                            self.source,
                            &expression,
                            "comprehension local may be uninitialized on this path",
                        ));
                    }
                    if (BUILTIN_FUNCTIONS.contains(&name)
                        || imre_ast::exceptions::builtin_kind(name).is_some())
                        && binding.is_none()
                        && self.local_function_binding(expression).is_none()
                    {
                        return Err(self.unsupported_builtin(name, &expression));
                    }
                    if matches!(
                        binding,
                        Some(Binding::IntrinsicModule(
                            crate::modules::IntrinsicModule::Builtins
                        ))
                    ) {
                        return Err(
                            self.unsupported_builtin("the builtin module as a value", &expression)
                        );
                    }
                    if self.graph.modules[self.module].is_program_source()
                        && matches!(binding, Some(Binding::IntrinsicModule(_)))
                    {
                        return Err(self.unsupported_builtin(name, &expression));
                    }
                    if let Some(Binding::Definition(_) | Binding::TypeAlias(..)) = binding {
                        return Err(self.classified_error(
                            Kind::UnsupportedRepresentation,
                            &expression,
                            "this definition cannot be passed as a value. Call it directly",
                        ));
                    }
                    if self.graph.name_lookup(self.module, expression, name)
                        == Some(crate::analysis::NameLookup::Slot)
                    {
                        return Err(error(
                            self.source,
                            &expression,
                            &format!("{name:?} may be read before it is assigned"),
                        ));
                    }
                    let diagnostic = error(
                        self.source,
                        &expression,
                        &format!("cannot find `{name}` in this scope"),
                    );
                    return Err(if let Some(candidate) = self.similar_local(name) {
                        diagnostic.help(format!("did you mean `{candidate}`?"))
                    } else {
                        diagnostic
                    });
                };
                return self.read_name_slot(expression, name.id(), slot);
            }
            ast::ExprKind::List(list) => return self.inferred_list(list, !self.module_scope),
            ast::ExprKind::Dict(dict) => {
                if dict
                    .items()
                    .iter()
                    .any(|item| item.key.is_none() && self.probe_document(item.value))
                {
                    return Ok(self.document_literal(expression, documents::MAP)?.unwrap());
                }
                return self.dictionary(dict, None, None);
            }
            ast::ExprKind::Set(set) => return self.set_literal(set, None, None),
            ast::ExprKind::Tuple(tuple) => {
                if tuple
                    .elts()
                    .iter()
                    .any(|v| matches!(v.classify(), ast::ExprKind::Starred(_)))
                {
                    return self.expanded_tuple(tuple, None);
                }
                let values = tuple
                    .elts()
                    .iter()
                    .map(|value| self.expr(value))
                    .collect::<StdResult<Vec<_>, _>>()?;
                let values = if values
                    .iter()
                    .all(|value| matches!(value.ty, Type::Document(_)))
                    && values.windows(2).any(|v| v[0].ty != v[1].ty)
                {
                    values
                        .into_iter()
                        .map(|v| self.document_coerce(v, documents::ANY, &tuple))
                        .collect::<StdResult<Vec<_>, _>>()?
                } else {
                    values
                };
                let ty = self
                    .types
                    .tuple(values.iter().map(|value| value.ty).collect());
                if callables::invalid_aggregate(ty, self.types) {
                    self.defer_layout_error(&tuple);
                }
                (ty, ExprKind::Tuple(values))
            }
            ast::ExprKind::UnaryOp(unary) => {
                if let Some(literal) = literals::signed_number(expression, |ty| {
                    ty == Type::Float || (ty == Type::Int && self.graph.policy.wraps_integers())
                }) {
                    return Ok(self.graph.policy.literal(literal));
                }
                let value = if unary.op() == ast::UnaryOp::Not {
                    self.condition_at(unary.operand(), None)?
                } else {
                    self.expr(unary.operand())?
                };
                let ty = match unary.op() {
                    ast::UnaryOp::Not => Type::Bool,
                    ast::UnaryOp::Invert => {
                        self.expect(Type::Int, value.ty, &expression)?;
                        Type::Int
                    }
                    ast::UnaryOp::USub | ast::UnaryOp::UAdd => {
                        if matches!(value.ty, Type::Union(_))
                            && value.ty == self.types.int_or_float()
                        {
                            return Ok(self.number_sign(unary.op(), value));
                        }
                        if value.ty == Type::Calendar(ir::CalendarType::Delta)
                            && unary.op() == ast::UnaryOp::USub
                        {
                            return Ok(calendar::op(ir::CalendarOp::Negate, value.ty, vec![value]));
                        }
                        if self.types.is_counter(value.ty) {
                            let op = if unary.op() == ast::UnaryOp::UAdd {
                                ir::CounterOp::Positive
                            } else {
                                ir::CounterOp::Negative
                            };
                            return Ok(Expr {
                                ty: value.ty,
                                kind: ExprKind::Builtin(
                                    Builtin::CounterMath { op, inplace: false },
                                    vec![value],
                                ),
                            });
                        }
                        if !matches!(value.ty, Type::Int | Type::Float) {
                            return Err(error(
                                self.source,
                                &expression,
                                "unary signs require int or float",
                            ));
                        }
                        value.ty
                    }
                };
                return Ok(Expr::unary(unary.op(), value, ty));
            }
            ast::ExprKind::BoolOp(boolean) => {
                return self.boolean_value(boolean, None);
            }
            ast::ExprKind::Compare(compare) => {
                if let Some(taken) = crate::modules::version_prefix(expression, |v| self.resolve(v))
                {
                    return Ok(Expr::boolean(taken));
                }
                // Only a resolved exception class and a live exception local
                // have the native layout for an exact type test. A catch
                // predicate would incorrectly include subclasses here.
                if let Some([op @ (CmpOp::Is | CmpOp::IsNot | CmpOp::Eq | CmpOp::NotEq)]) =
                    compare.ops().as_array()
                    && let Some(
                        [
                            ast::ExprKind::Call(call),
                            target @ ast::ExprKind::Name(name),
                        ],
                    ) = compare
                        .operands()
                        .as_array()
                        .map(|nodes| nodes.map(|node| node.classify()))
                    && self.unshadowed_builtin(call.func(), "type")
                    && call.arguments().keywords().is_empty()
                    && let Some([arg @ ast::ExprKind::Name(local)]) = call
                        .arguments()
                        .args()
                        .as_array()
                        .map(|nodes| nodes.map(|node| node.classify()))
                    && let Some(&slot) = self.names.get(local.id())
                    && self.locals[slot] == Type::Exception
                    && !self.names.contains_key(name.id())
                    && (self.unshadowed_builtin(target.view(), name.id())
                        || self.resolve(target.view()).is_some())
                    && let Some(kind) = self.exception_category(target.view())
                {
                    let value = self.expr_expected(arg.view(), Type::Exception)?;
                    let exact = Expr {
                        ty: Type::Bool,
                        kind: ExprKind::Builtin(Builtin::ExceptionExact(kind), vec![value]),
                    };
                    return Ok(if matches!(op, CmpOp::IsNot | CmpOp::NotEq) {
                        Expr::not(exact)
                    } else {
                        exact
                    });
                }
                if let Some((left, op, right)) = self.identity_test(expression) {
                    return self.identity_comparison(left, right, op, &expression);
                }
                if compare.ops().len() == 1
                    && matches!(compare.ops().at(0), ast::CmpOp::In | ast::CmpOp::NotIn)
                {
                    let key = self.expr(compare.operands().at(0))?;
                    if let ast::ExprKind::Set(display) = compare.operands().at(1).classify()
                        && let Some(found) = self.optional_text_membership(&key, display)?
                    {
                        return Ok(if compare.ops().at(0) == CmpOp::NotIn {
                            Expr::not(found)
                        } else {
                            found
                        });
                    }
                    let receiver = Self::string_value(self.expr(compare.operands().at(1))?);
                    if self
                        .types
                        .element(receiver.ty)
                        .is_some_and(|ty| self.identity_record(ty))
                        && (key.ty == Type::None || self.identity_record(key.ty))
                    {
                        let found = self.identity_list_contains(key, receiver);
                        return Ok(if compare.ops().at(0) == CmpOp::NotIn {
                            Expr::not(found)
                        } else {
                            found
                        });
                    }
                    if let Some((dict, target, _)) = self.optional_plain_dict(receiver.ty) {
                        let key = if target == Type::Str {
                            Self::string_value(key)
                        } else {
                            key
                        };
                        self.expect(target, key.ty, &expression)?;
                        let mut scope = calls::ArgumentScope::default();
                        // Membership evaluates its key before the container.
                        let key = scope.hold(self, key);
                        let source = scope.hold(self, receiver);
                        let mapping = Self::require_dict(
                            source,
                            dict,
                            "argument of type 'NoneType' is not a container or iterable",
                        );
                        let found = Expr {
                            ty: Type::Bool,
                            kind: ExprKind::Builtin(Builtin::DictContains, vec![key, mapping]),
                        };
                        return Ok(scope.finish(if compare.ops().at(0) == CmpOp::NotIn {
                            Expr::not(found)
                        } else {
                            found
                        }));
                    }
                    if matches!(receiver.ty, Type::WeakKeyDict(_))
                        && self.types.is_stream_handle(key.ty)
                    {
                        let mut scope = calls::ArgumentScope::default();
                        let key = scope.hold(self, key);
                        let found =
                            self.weak_operation(receiver, key, None, Type::Bool, &expression)?;
                        return Ok(scope.finish(if compare.ops().at(0) == ast::CmpOp::NotIn {
                            Expr::not(found)
                        } else {
                            found
                        }));
                    }
                    if matches!(receiver.ty, Type::WeakKeyDict(_)) && key.ty == Type::Int {
                        // WeakKeyDictionary.__contains__ converts TypeError to False.
                        return Ok(Expr {
                            ty: Type::Bool,
                            kind: ExprKind::Scope {
                                body: vec![Statement::Expr(key), Statement::Expr(receiver)],
                                value: Box::new(Expr::boolean(
                                    compare.ops().at(0) == ast::CmpOp::NotIn,
                                )),
                                clear: Vec::new(),
                            },
                        });
                    }
                    let contains = match receiver.ty {
                        Type::JsonRoot | Type::JsonValue | Type::JsonObject => {
                            Some(Builtin::JsonContains)
                        }
                        Type::Document(_) => Some(Builtin::Document(ir::DocumentOp::ContainsStr)),
                        _ => None,
                    };
                    if let Some(contains) = contains
                        && matches!(key.ty, Type::Str | Type::StrLiteral(_))
                    {
                        let found = Expr {
                            ty: Type::Bool,
                            kind: ExprKind::Builtin(contains, vec![key, receiver]),
                        };
                        return Ok(if compare.ops().at(0) == ast::CmpOp::NotIn {
                            Expr::not(found)
                        } else {
                            found
                        });
                    }
                    if receiver.ty == Type::Context && !matches!(key.ty, Type::ContextVar(_)) {
                        return self.context_key_error(
                            receiver,
                            key,
                            None,
                            true,
                            Type::Bool,
                            &expression,
                        );
                    }
                    if receiver.ty == Type::Context && matches!(key.ty, Type::ContextVar(_)) {
                        let found = contextvars::op(
                            ir::ContextOperation::ContextContains,
                            Type::Bool,
                            vec![key, receiver],
                        );
                        return Ok(if compare.ops().at(0) == ast::CmpOp::NotIn {
                            Expr::not(found)
                        } else {
                            found
                        });
                    }
                    let receiver = if matches!(receiver.ty, Type::Document(_)) {
                        self.document_map(receiver)
                    } else {
                        receiver
                    };
                    if let Type::Class(class) = receiver.ty
                        && (self.classes.declarations.definitions[class].mapping
                            || self.classes.declarations.definitions[class]
                                .concrete_methods
                                .contains("__contains__"))
                    {
                        let found = self.record_membership(class, key, receiver, &expression)?;
                        return Ok(if compare.ops().at(0) == ast::CmpOp::NotIn {
                            Expr::not(found)
                        } else {
                            found
                        });
                    }
                    if receiver.ty == Type::Bytes {
                        return self.bytes_membership(
                            key,
                            receiver,
                            compare.ops().at(0),
                            expression,
                        );
                    }
                    if let Some(item @ (Type::Int | Type::Str)) =
                        self.types.collection_item(receiver.ty).or_else(|| {
                            self.types
                                .var_tuple_element(receiver.ty)
                                .filter(|&ty| ty == Type::Int)
                        })
                    {
                        let key = if item == Type::Str {
                            Self::string_value(key)
                        } else {
                            key
                        };
                        self.expect(item, key.ty, &expression)?;
                        let found = self.collection_contains(key, receiver, item);
                        return Ok(if compare.ops().at(0) == ast::CmpOp::NotIn {
                            Expr::not(found)
                        } else {
                            found
                        });
                    }
                    if let Some(fields) = self.types.fields(receiver.ty) {
                        let scalar = match key.ty {
                            Type::StrLiteral(_) => Type::Str,
                            ty => ty,
                        };
                        if !fields.is_empty()
                            && (!matches!(
                                scalar,
                                Type::Str
                                    | Type::Int
                                    | Type::Bool
                                    | Type::Bytes
                                    | Type::IntEnum(_)
                                    | Type::StrEnum(_)
                                    | Type::Enum(_)
                            ) || fields.iter().any(|&field| field != scalar))
                        {
                            self.defer_layout_error(&compare);
                        }
                        return Ok(Expr {
                            ty: Type::Bool,
                            kind: ExprKind::Compare(
                                vec![key, receiver],
                                compare.ops().iter().collect::<Vec<_>>(),
                            ),
                        });
                    }
                    if self.types.var_tuple_element(receiver.ty) == Some(Type::Str)
                        && matches!(key.ty, Type::Int | Type::None | Type::Bool | Type::Float)
                    {
                        let result = Expr::boolean(compare.ops().at(0) == ast::CmpOp::NotIn);
                        let result = self.evaluated_receiver(Some(receiver), result);
                        return Ok(self.evaluated_receiver(Some(key), result));
                    }
                    let receiver = if receiver.ty == Type::ModuleNamespace {
                        errno::op(ir::ErrnoOperation::Keys, Type::StringKeys, vec![receiver])
                    } else {
                        receiver
                    };
                    let (key_type, builtin) = if let Some((target_key, _)) =
                        self.types.mapping(receiver.ty)
                    {
                        if target_key == Type::Int && key.ty == Type::ObjectValue {
                            (key.ty, Builtin::Errno(ir::ErrnoOperation::MemberContains))
                        } else if matches!(target_key, Type::IntEnum(_)) && key.ty == Type::Int {
                            (Type::Int, Builtin::DictContains)
                        } else {
                            (target_key, Builtin::DictContains)
                        }
                    } else if let Some((key, _)) = self.types.read_only_entries(receiver.ty) {
                        (key, Builtin::DictContains)
                    } else if let Some((key, _)) = self.types.chainmap_entries(receiver.ty) {
                        (key, Builtin::ChainMapContains)
                    } else if receiver.ty == Type::Str {
                        (Type::Str, Builtin::StringContains)
                    } else if let Some(element @ (Type::Int | Type::Str | Type::Bool)) =
                        self.types.deque_element(receiver.ty)
                    {
                        (element, Builtin::DequeContains)
                    } else if let Some(element) = self.types.readable_set_element(receiver.ty) {
                        (element, Builtin::SetContains)
                    } else if let Some(ty) = self.types.element(receiver.ty)
                        && self.types.is_value_struct(ty)
                    {
                        (ty, Builtin::StructListContains)
                    } else if receiver.ty == Type::ListInt {
                        (self.types.optional(Type::Int), Builtin::IntListContains)
                    } else if self.types.var_tuple_element(receiver.ty) == Some(Type::Str) {
                        (Type::Str, Builtin::StringTupleContains)
                    } else if self.types.element(receiver.ty) == Some(Type::Str) {
                        (Type::Str, Builtin::StringListContains)
                    } else if receiver.ty == Type::Unrepresented
                        || (key.ty == Type::Float
                            && self.types.element(receiver.ty) == Some(Type::Float))
                    {
                        return Err(self.unsupported_builtin("membership", &expression));
                    } else {
                        return Err(error(
                            self.source,
                            &expression,
                            "membership requires a concrete dictionary or set",
                        ));
                    };
                    let key = if self.types.read_only_entries(receiver.ty).is_some()
                        && key_type == Type::ObjectValue
                    {
                        let key = self.coerce(key, key_type, &expression)?;
                        self.check_boxed_mapping_key(&key, &expression)?;
                        key
                    } else if receiver.ty == Type::ListInt
                        || self.types.payload(key_type).is_some() && self.types.table_key(key_type)
                    {
                        self.coerce(key, key_type, &expression)?
                    } else if key_type == Type::Str {
                        Self::string_value(key)
                    } else {
                        key
                    };
                    self.expect(key_type, key.ty, &expression)?;
                    let mut result = Expr {
                        ty: Type::Bool,
                        kind: ExprKind::Builtin(builtin, vec![key, receiver]),
                    };
                    if compare.ops().at(0) == ast::CmpOp::NotIn {
                        result = Expr::not(result);
                    }
                    return Ok(result);
                }
                let mut values = Vec::new();
                let mut exit = None;
                for (index, value) in compare.operands().iter().enumerate() {
                    values.push(self.expr(value)?);
                    if compare.ops().len() > 1 && index != 0 {
                        self.merge_exit(&mut exit);
                    }
                }
                if let Some(exit) = exit {
                    self.restore_state(exit);
                }

                // Inequality is an independent slot. A subclass or an
                // optional owner may require reflected dispatch.
                if compare.ops().iter().any(|op| op == ast::CmpOp::NotEq)
                    && values
                        .iter()
                        .any(|value| self.needs_record_inequality(value.ty))
                {
                    if let Some([ast::CmpOp::NotEq]) = compare.ops().as_array()
                        && let Type::Class(id) = values[0].ty
                        && values[0].ty == values[1].ty
                        && !self.classes.has_concrete_subclasses(id)
                    {
                        self.require_protocol(id, "__ne__", &expression)?;
                        let right = values.pop().unwrap();
                        let result = self.record_slot(
                            id,
                            values.pop().unwrap(),
                            "__ne__",
                            &[right],
                            &expression,
                        )?;
                        self.expect(Type::Bool, result.ty, &expression)?;
                        return Ok(result);
                    }
                    return Err(error(
                        self.source,
                        &expression,
                        "custom inequality requires identical exact record types",
                    ));
                }
                if compare.ops().iter().any(|op| {
                    matches!(
                        op,
                        ast::CmpOp::Eq | ast::CmpOp::NotEq | ast::CmpOp::In | ast::CmpOp::NotIn
                    )
                }) && values.iter().any(|v| self.needs_record_equality(v.ty))
                {
                    let Some([op @ (ast::CmpOp::Eq | ast::CmpOp::NotEq)]) =
                        compare.ops().as_array()
                    else {
                        return Err(error(
                            self.source,
                            &expression,
                            "custom equality requires a direct comparison",
                        ));
                    };
                    let Type::Class(class) = values[0].ty else {
                        return Err(error(
                            self.source,
                            &expression,
                            "custom equality requires two exact records",
                        ));
                    };
                    let right = values.pop().unwrap();
                    let left = values.pop().unwrap();
                    let equal =
                        if left.ty != right.ty || self.classes.has_concrete_subclasses(class) {
                            self.guarded_record_equality(left, right, &expression)?
                        } else {
                            self.require_protocol(class, "__eq__", &expression)?;
                            self.slot_equal(left, right, &expression)?
                        };
                    return Ok(if op == ast::CmpOp::NotEq {
                        Expr::not(equal)
                    } else {
                        equal
                    });
                }
                if values.iter().any(|v| self.custom_key(v.ty))
                    && compare
                        .ops()
                        .iter()
                        .any(|op| matches!(op, ast::CmpOp::Eq | ast::CmpOp::NotEq))
                {
                    if let Some([op @ (ast::CmpOp::Eq | ast::CmpOp::NotEq)]) =
                        compare.ops().as_array()
                    {
                        let right = values.pop().unwrap();
                        let left = values.pop().unwrap();
                        let equal = self.slot_equal(left, right, &expression)?;
                        return Ok(if op == ast::CmpOp::NotEq {
                            Expr::not(equal)
                        } else {
                            equal
                        });
                    }
                    return Err(error(
                        self.source,
                        &expression,
                        "chained custom equality is unsupported",
                    ));
                }
                if matches!(
                    compare.ops().as_array(),
                    Some([ast::CmpOp::Eq | ast::CmpOp::NotEq])
                ) && values
                    .iter()
                    .all(|value| self.types.element(value.ty).is_some())
                    && values.iter().any(
                        |value| matches!(&value.kind, ExprKind::List(items) if items.is_empty()),
                    )
                {
                    // With one empty list, equality only compares emptiness. No elements are read.
                    values = values
                        .into_iter()
                        .map(|list| self.truth_value(list))
                        .collect();
                }
                let ops = compare.ops().iter().collect::<Vec<_>>();
                if values.iter().any(|v| matches!(v.ty, Type::WeakProxy(_))) {
                    return self.weak_proxy_comparison(values, &ops, expression);
                }
                if values
                    .iter()
                    .any(|v| matches!(v.ty, Type::Class(id) if self.fraction_class(id)))
                    && compare
                        .ops()
                        .iter()
                        .any(|op| !matches!(op, ast::CmpOp::Is | ast::CmpOp::IsNot))
                {
                    return Err(
                        self.unsupported_builtin("Fraction numeric comparison", &expression)
                    );
                }
                let decimal =
                    |value: &Expr| matches!(value.ty, Type::Class(id) if self.decimal_class(id));
                if values.iter().any(decimal) {
                    for (pair, op) in values.windows(2).zip(compare.ops().iter()) {
                        let unsupported_numeric_op = match op {
                            ast::CmpOp::Is | ast::CmpOp::IsNot => false,
                            ast::CmpOp::Eq | ast::CmpOp::NotEq => {
                                pair.iter().any(|v| v.ty == Type::Float)
                            }
                            _ => true,
                        };
                        if unsupported_numeric_op
                            && pair.iter().any(decimal)
                            && pair.iter().all(|v| {
                                decimal(v)
                                    || matches!(
                                        v.ty,
                                        Type::Int | Type::Bool | Type::Float | Type::IntEnum(_)
                                    )
                            })
                        {
                            return Err(error(
                                self.source,
                                &expression,
                                "native Decimal numeric comparisons are unsupported",
                            ));
                        }
                    }
                    return Err(self.unsupported_builtin("Decimal comparison", &expression));
                }
                if let Some([op @ (ast::CmpOp::Eq | ast::CmpOp::NotEq)]) = compare.ops().as_array()
                    && values
                        .iter()
                        .any(|v| self.types.mapping(v.ty) == Some((Type::Str, documents::SCALAR)))
                    && values.iter().all(|v| {
                        matches!(
                            self.types.mapping(v.ty),
                            Some((Type::Str, documents::ANY | documents::SCALAR))
                        )
                    })
                {
                    // Both dictionaries store tagged values. One has only exact scalars, so
                    // two identity-sensitive values (such as NaNs) cannot face each other.
                    // This view is for the comparison only; mutation retains its value contract.
                    let ty = self.types.dict(Type::Str, documents::ANY);
                    let values = values
                        .into_iter()
                        .map(|v| {
                            if v.ty == ty {
                                v
                            } else {
                                Expr {
                                    ty,
                                    kind: ExprKind::Builtin(Builtin::RecordView, vec![v]),
                                }
                            }
                        })
                        .collect();
                    return Ok(Expr {
                        ty: Type::Bool,
                        kind: ExprKind::Compare(values, vec![op]),
                    });
                }
                if let Some([op @ (ast::CmpOp::Eq | ast::CmpOp::NotEq)]) = compare.ops().as_array()
                    && (values.iter().all(|v| v.ty == Type::SourceModule)
                        || values.iter().any(|v| v.ty == Type::None)
                            && values.iter().any(|v| {
                                matches!(
                                    self.types.payload(v.ty).unwrap_or(v.ty),
                                    Type::RegexMatch | Type::RegexBytesMatch
                                )
                            }))
                {
                    return Ok(Self::identity_result(values, op == ast::CmpOp::NotEq));
                }
                if values.iter().all(|v| matches!(v.ty, Type::ForwardRef(_))) {
                    if !compare
                        .ops()
                        .iter()
                        .all(|op| matches!(op, ast::CmpOp::Eq | ast::CmpOp::NotEq))
                    {
                        return Err(error(
                            self.source,
                            &expression,
                            "ForwardRef has no ordering",
                        ));
                    }

                    return Ok(Expr {
                        ty: Type::Bool,
                        kind: ExprKind::Compare(values, ops),
                    });
                }
                if let Some(first) = values.first()
                    && self.types.ordered_tuple_comparison(first.ty)
                    && values.iter().all(|v| v.ty == first.ty)
                    && compare
                        .ops()
                        .iter()
                        .all(|op| Compare::from_operator(op).is_some())
                {
                    return Ok(Expr {
                        ty: Type::Bool,
                        kind: ExprKind::Compare(values, ops),
                    });
                }
                let mut values = self.numeric_union_comparison(values);
                if let Some(result) = self.number_comparison(&values, &ops) {
                    return Ok(result);
                }
                if let Some(result) = self.optional_comparison(&values, &ops) {
                    return Ok(result);
                }
                if let Some(eq) = self.disjoint_union_equality(&mut values, &ops) {
                    return Ok(eq);
                }
                if let Some(eq) = self.document_string_equality(&mut values, &ops) {
                    return Ok(eq);
                }
                if !self.graph.plain_native
                    && let Some(result) = text::slice_equality(self.types, &mut values, &ops)
                {
                    return Ok(result);
                }
                if let Some(result) = calendar::equality(self.types, &mut values, &ops) {
                    return Ok(result);
                }
                if values
                    .iter()
                    .any(|value| matches!(value.ty, Type::CmpKey(..)))
                {
                    return self.cmp_key_chain(values, &ops, &expression);
                }
                if let ([left, right], Some([op])) = (values.as_slice(), compare.ops().as_array())
                    && let Some(result) = inspect::equality(left, right, op)
                {
                    return Ok(result);
                }
                if compare
                    .ops()
                    .iter()
                    .all(|op| matches!(op, ast::CmpOp::Eq | ast::CmpOp::NotEq))
                {
                    for value in &mut values {
                        if let Type::Class(class) = value.ty
                            && self.native_mock(class)
                        {
                            *value = self.mock_node(value.clone(), class);
                        }
                    }
                }
                if values.iter().any(|value| {
                    matches!(
                        value.ty,
                        Type::JsonRoot | Type::JsonValue | Type::JsonObject
                    )
                }) {
                    return json::compare(values, &ops, self.source, expression);
                }
                let uuid_and_scalar = |uuid: Type, other: Type| {
                    matches!(uuid, Type::Class(id) if self.classes.declarations.definitions[id].is_uuid(self.graph))
                        && self.types.immutable_key_field(uuid)
                        && matches!(
                            other,
                            Type::Int
                                | Type::Bool
                                | Type::Float
                                | Type::Str
                                | Type::StrLiteral(_)
                                | Type::Bytes
                                | Type::None
                        )
                };
                if let Some([op @ (ast::CmpOp::Eq | ast::CmpOp::NotEq)]) = compare.ops().as_array()
                    && let [left, right] = values.as_slice()
                    && (matches!(left.ty, Type::Enum(_) | Type::BuiltinClass)
                        || matches!(right.ty, Type::Enum(_) | Type::BuiltinClass)
                        || uuid_and_scalar(left.ty, right.ty)
                        || uuid_and_scalar(right.ty, left.ty))
                    && left.ty != right.ty
                    && [left.ty, right.ty].into_iter().all(|ty| {
                        self.types.payload(ty).is_none() && self.types.members(ty).is_none()
                    })
                {
                    return Ok(Expr {
                        ty: Type::Bool,
                        kind: ExprKind::Scope {
                            body: values.into_iter().map(Statement::Expr).collect(),
                            value: Box::new(Expr::boolean(op == ast::CmpOp::NotEq)),
                            clear: Vec::new(),
                        },
                    });
                }
                let scalar = |ty| match self.types.payload(ty).unwrap_or(ty) {
                    Type::StrLiteral(_) => Type::Str,
                    ty => ty,
                };
                if let Some([op @ (ast::CmpOp::Eq | ast::CmpOp::NotEq)]) = compare.ops().as_array()
                    && let [left, right] = values.as_slice()
                    && (self.types.payload(left.ty).is_some()
                        || self.types.payload(right.ty).is_some())
                    && matches!(scalar(left.ty), Type::Str | Type::Int)
                    && scalar(left.ty) == scalar(right.ty)
                {
                    return Ok(Expr {
                        ty: Type::Bool,
                        kind: ExprKind::Compare(values, vec![op]),
                    });
                }
                if let [left, right] = values.as_slice()
                    && matches!(
                        compare.ops().as_array(),
                        Some([ast::CmpOp::Eq | ast::CmpOp::NotEq])
                    )
                    && (self.types.payload(left.ty).is_some()
                        || self.types.payload(right.ty).is_some())
                    && let ty @ (Type::IntEnum(_) | Type::StrEnum(_) | Type::Enum(_)) =
                        self.types.payload(left.ty).unwrap_or(left.ty)
                    && self.types.payload(right.ty).unwrap_or(right.ty) == ty
                {
                    return Ok(Self::identity_result(
                        values,
                        compare.ops().at(0) == ast::CmpOp::NotEq,
                    ));
                }
                if matches!(
                    compare.ops().as_array(),
                    Some([ast::CmpOp::Eq | ast::CmpOp::NotEq])
                ) && let [left, right] = values.as_slice()
                    && left.ty == right.ty
                    && self.types.is_text_bytes_union(left.ty)
                {
                    // Both tags denote exact builtins. The object comparison unwraps the other
                    // tagged word itself, so only one operand needs an owning view.
                    values[0] = self.coerce(left.clone(), Type::ObjectValue, &expression)?;
                }
                if values.iter().any(|value| value.ty == Type::ObjectValue) {
                    // Only one operand is erased. A numeric default of dict.get
                    // says nothing about the value stored under an existing key.
                    let reversed = values[0].ty != Type::ObjectValue;
                    if let Some(
                        [
                            op @ (ast::CmpOp::Lt
                            | ast::CmpOp::LtE
                            | ast::CmpOp::Gt
                            | ast::CmpOp::GtE),
                        ],
                    ) = compare.ops().as_array()
                        && matches!(
                            values[usize::from(!reversed)].ty,
                            Type::Int | Type::Bool | Type::Float
                        )
                    {
                        let op = ir::Compare::from_operator(op).unwrap();
                        return Ok(Expr {
                            ty: Type::Bool,
                            kind: ExprKind::Builtin(
                                Builtin::ObjectNumberOrder { op, reversed },
                                values,
                            ),
                        });
                    }
                    if !matches!(
                        compare.ops().as_array(),
                        Some([ast::CmpOp::Eq | ast::CmpOp::NotEq])
                    ) || !values.iter().all(|v| {
                        self.forwarding_value_supported(v.ty)
                            || self.object_value_supported(v.ty)
                            || self.types.mapping(v.ty) == Some((Type::Int, Type::Str))
                    }) {
                        return Err(error(
                            self.source,
                            &expression,
                            "object values support equality with scalars, tuples, typed lists, eligible dataclasses, or integer-to-string dictionaries",
                        ));
                    }
                    let eq = Expr {
                        ty: Type::Bool,
                        kind: ExprKind::Builtin(Builtin::SystemExitCodeEqual { reversed }, values),
                    };
                    return Ok(
                        if matches!(compare.ops().at(0), ast::CmpOp::NotEq | ast::CmpOp::IsNot) {
                            Expr::not(eq)
                        } else {
                            eq
                        },
                    );
                }
                // Python StrEnum compares by its underlying str value, even
                // against raw str or a member of another enum. A same-class
                // equality chain can keep canonical native tags throughout.
                if values.iter().any(|v| matches!(v.ty, Type::StrEnum(_)))
                    && values
                        .iter()
                        .all(|v| matches!(v.ty, Type::Str | Type::StrEnum(_) | Type::StrLiteral(_)))
                    && !values.iter().all(|v| v.ty == values[0].ty)
                {
                    values = values.into_iter().map(Self::string_value).collect();
                }
                if values.iter().any(|v| matches!(v.ty, Type::IntEnum(_)))
                    && values
                        .iter()
                        .all(|v| matches!(v.ty, Type::IntEnum(_) | Type::Int | Type::Float))
                {
                    values = values.into_iter().map(Self::enum_integer).collect();
                }
                if let Some(
                    [op @ (ast::CmpOp::Lt | ast::CmpOp::Gt | ast::CmpOp::LtE | ast::CmpOp::GtE)],
                ) = compare.ops().as_array()
                    && (matches!(op, ast::CmpOp::Lt | ast::CmpOp::Gt)
                        || matches!(values[0].ty, Type::Class(_)))
                    && values[0].ty == values[1].ty
                    && matches!(values[0].ty, Type::Class(_) | Type::Tuple(_))
                    && !self.types.ordered_key(values[0].ty)
                {
                    let mut scope = calls::ArgumentScope::default();
                    let left = scope.hold(self, values.remove(0));
                    let right = scope.hold(self, values.remove(0));
                    let result = self.record_order(left, right, op, &expression)?;
                    return Ok(scope.finish(result));
                }
                for (op, pair) in compare.ops().iter().zip(values.windows(2)) {
                    let ty = self.types.sequence_layout(pair[0].ty);
                    let right = self.types.sequence_layout(pair[1].ty);
                    if matches!(
                        op,
                        ast::CmpOp::Lt | ast::CmpOp::LtE | ast::CmpOp::Gt | ast::CmpOp::GtE
                    ) && (matches!(ty, Type::Deque(_)) || matches!(right, Type::Deque(_)))
                    {
                        return Err(
                            self.unsupported_builtin("collections.deque ordering", &expression)
                        );
                    }
                    if ty == Type::Context || right == Type::Context {
                        return Err(error(
                            self.source,
                            &expression,
                            "Context mapping equality requires comparing arbitrary bound Python values",
                        ));
                    }
                    if self.types.contains_module_spec(ty) || self.types.contains_module_spec(right)
                    {
                        return Err(error(
                            self.source,
                            &expression,
                            "ModuleSpec rich comparison requires dynamic attribute protocol support",
                        ));
                    }
                    if ty != right
                        && matches!(
                            compare.ops().as_array(),
                            Some([ast::CmpOp::Eq | ast::CmpOp::NotEq])
                        )
                        && matches!(
                            (self.types.element(ty), self.types.element(right)),
                            (Some(Type::Unrepresented), Some(_))
                                | (Some(_), Some(Type::Unrepresented))
                        )
                    {
                        self.defer_layout_error(&expression);
                        return Ok(Expr {
                            ty: Type::Bool,
                            kind: ExprKind::Compare(values, vec![op]),
                        });
                    }
                    // Set order is containment, not iteration order.
                    if ty == right
                        && matches!(ty, Type::Set(_))
                        && matches!(op, CmpOp::Lt | CmpOp::LtE | CmpOp::Gt | CmpOp::GtE)
                    {
                        continue;
                    }
                    // Counters compare counts even when their key representations differ.
                    if self.types.is_counter(ty)
                        && self.types.is_counter(right)
                        && Compare::from_operator(op).is_some()
                    {
                        continue;
                    }
                    if (self.types.is_ordered_dict(ty) || self.types.is_ordered_dict(right))
                        && self.types.mapping(ty) == self.types.mapping(right)
                        && matches!(op, ast::CmpOp::Eq | ast::CmpOp::NotEq)
                    {
                        continue;
                    }
                    let numeric = matches!(ty, Type::Int | Type::Float)
                        && matches!(right, Type::Int | Type::Float);
                    let records = matches!(op, ast::CmpOp::Eq | ast::CmpOp::NotEq)
                        && matches!((ty, right), (Type::Class(_), Type::Class(_)));
                    let tuples = matches!((ty, right), (Type::Tuple(_), Type::Tuple(_)))
                        && (matches!(op, ast::CmpOp::Eq | ast::CmpOp::NotEq)
                            && self.types.fields(ty) == self.types.fields(right)
                            || self.types.common_tuple_order(ty, right));
                    let paths = ty.is_path() && right.is_path();
                    let variable_tuple = matches!(op, ast::CmpOp::Eq | ast::CmpOp::NotEq)
                        && matches!(
                            (ty, right),
                            (Type::VarTuple(_), Type::Tuple(_) | Type::VarTuple(_))
                                | (Type::Tuple(_), Type::VarTuple(_))
                        )
                        && self
                            .types
                            .var_tuple_element(ty)
                            .or_else(|| self.types.var_tuple_element(right))
                            .is_some_and(|elem| {
                                self.types.hashable_key(elem)
                                    && [ty, right].into_iter().all(|t| {
                                        self.types.var_tuple_element(t) == Some(elem)
                                            || self
                                                .types
                                                .fields(t)
                                                .is_some_and(|fs| fs.iter().all(|&f| f == elem))
                                    })
                            });
                    let dates = [ty, right].iter().all(|t| {
                        matches!(
                            t,
                            Type::Calendar(ir::CalendarType::Date | ir::CalendarType::DateTime)
                        )
                    });
                    if !numeric && !records && !paths && !tuples && !variable_tuple && !dates {
                        if matches!(op, ast::CmpOp::Eq | ast::CmpOp::NotEq)
                            && ty != right
                            && self.types.element(ty).is_some()
                            && self.types.element(right).is_some()
                        {
                            // The other list is a comparison operand, not a destination.
                            return Err(self.unsupported_builtin("list comparison", &expression));
                        }
                        self.expect(ty, right, &expression)?;
                    }
                    let strings = matches!(ty, Type::Str | Type::StrLiteral(_))
                        && matches!(right, Type::Str | Type::StrLiteral(_));
                    let ordered = numeric
                        || strings
                        || ty.is_posix_path() && right.is_posix_path()
                        || matches!(
                            ty,
                            Type::Bytes
                                | Type::ClockTime
                                | Type::Calendar(
                                    ir::CalendarType::Delta
                                        | ir::CalendarType::Date
                                        | ir::CalendarType::DateTime
                                )
                        )
                        || matches!(ty, Type::Tuple(_)) && self.types.ordered_key(ty);
                    if Compare::from_operator(op).is_none()
                        || !ordered && !matches!(op, ast::CmpOp::Eq | ast::CmpOp::NotEq)
                    {
                        return Err(self.unsupported_comparison(&expression, ty, right));
                    }
                    if matches!(ty, Type::Patch(_)) {
                        return Err(error(
                            self.source,
                            &expression,
                            "comparison of unified-diff objects is unsupported",
                        ));
                    }
                    if matches!(
                        ty,
                        Type::RegexPattern
                            | Type::RegexMatch
                            | Type::RegexBytesPattern
                            | Type::RegexBytesMatch
                    ) {
                        return Err(error(
                            self.source,
                            &expression,
                            "regex objects do not support value comparisons in Imre",
                        ));
                    }
                    let comparable_list = self.types.element(ty).is_some_and(|item| {
                        item == Type::Str
                            || self.types.is_value_struct(item)
                            || matches!(item, Type::Tuple(_)) && self.types.hashable_key(item)
                    });
                    // Ordinary dictionaries compare their entries independently of insertion order.
                    // Only enable value kinds whose Python equality has no user callbacks or boxed NaN identity.
                    let scalar_dict = self.types.mapping(ty).is_some_and(|(_, value)| {
                        matches!(
                            value,
                            Type::None
                                | Type::Bool
                                | Type::Int
                                | Type::Str
                                | Type::Bytes
                                | Type::BuiltinClass
                        )
                    });
                    let comparable = match ty {
                        Type::List(_) => comparable_list,
                        Type::Dict(_) => self.types.is_counter(ty) || scalar_dict,
                        Type::Tuple(_) => self.types.hashable_key(ty),
                        Type::VarTuple(_) => variable_tuple,
                        Type::ListInt
                        | Type::ChainMap(_)
                        | Type::ReadOnlyObjectMapping
                        | Type::ReadOnlyMapping(_)
                        | Type::StringKeys
                        | Type::Optional(_)
                        | Type::Union(_) => false,
                        Type::NullContext(_)
                        | Type::ForwardRef(_)
                        | Type::AnnotationValue(_)
                        | Type::Int
                        | Type::Float
                        | Type::StrEnum(_)
                        | Type::Enum(_)
                        | Type::Str
                        | Type::StrLiteral(_)
                        | Type::BuiltinClass
                        | Type::Path
                        | Type::PurePath(_)
                        | Type::FrozenStrings
                        | Type::FrozenInts
                        | Type::Set(_)
                        | Type::Deque(_)
                        | Type::SimpleNamespace(_)
                        | Type::Bytes
                        | Type::Calendar(_)
                        | Type::ClockTime
                        | Type::Class(_)
                        | Type::Bool
                        | Type::None
                        | Type::TimedFileHandler
                        | Type::StrDescriptor(_)
                        | Type::PlainObject
                        | Type::PathInfo
                        | Type::Poll
                        | Type::Socket
                        | Type::ProcessSelectorClass
                        | Type::Hash
                        | Type::JsonDecoder
                        | Type::JsonEncoder
                        | Type::ZipFile
                        | Type::ZipInfo
                        | Type::CsvReader(_)
                        | Type::Exception
                        | Type::NamedException(_)
                        | Type::ObjectValue
                        | Type::ImportException
                        | Type::TimeoutExpired
                        | Type::TextIO
                        | Type::StringIO
                        | Type::TextWrapper
                        | Type::HandlerLock
                        | Type::CompletedProcess(..)
                        | Type::SourceModule
                        | Type::BytesIO
                        | Type::BinaryIO => true,
                        _ => {
                            return Err(self.unsupported_comparison(&expression, ty, right));
                        }
                    };
                    if !comparable {
                        return Err(error(
                            self.source,
                            &expression,
                            "container and optional value comparisons are unsupported",
                        ));
                    }
                }
                let result = Type::Bool;
                let result = Expr {
                    ty: result,
                    kind: ExprKind::Compare(values, ops),
                };
                return Ok(result);
            }
            ast::ExprKind::Subscript(subscript) => {
                if let Some(value) = self.tomllib_expression(expression, None)? {
                    return Ok(value);
                }
                if let Some(ty) = self.environ_item_type(subscript.value()) {
                    let key = self.expr_expected(subscript.slice(), ty)?;
                    return Ok(Expr {
                        ty,
                        kind: ExprKind::Builtin(
                            Builtin::process(ir::ProcessOperation::EnvironIndex {
                                bytes: ty == Type::Bytes,
                            }),
                            vec![key],
                        ),
                    });
                }
                if let Some(member) = self.enum_name_lookup(subscript)? {
                    return Ok(member);
                }
                if let ast::ExprKind::Attribute(attr) = subscript.value().classify()
                    && attr.attr().as_str() == "exceptions"
                {
                    let value = self.expr(attr.value())?;
                    if value.ty == Type::Exception {
                        let index = self.expr_expected(subscript.slice(), Type::Int)?;
                        return Ok(Expr {
                            ty: Type::Exception,
                            kind: ExprKind::Builtin(
                                Builtin::process(ir::ProcessOperation::ExceptionAt),
                                vec![value, index],
                            ),
                        });
                    }
                }
                if self.resolve(subscript.value()) == Some(Binding::Intrinsic(Intrinsic::Callable))
                {
                    return Err(self.unsupported_builtin("a parameterized Callable", &subscript));
                }
                let list = Self::enum_text(self.expr(subscript.value())?);
                if list.ty == Type::Unrepresented {
                    return Err(self.unsupported_builtin("indexing", &subscript));
                }
                if self.dict_or_record(list.ty).is_some() {
                    return self.dict_or_record_item(list, subscript.slice(), &expression);
                }
                if self.mapping_class(list.ty).is_some()
                    || matches!(list.ty, Type::Class(class) if self.classes.methods[class].contains_key("__getitem__"))
                {
                    let key = self.expr(subscript.slice())?;
                    return self.record_primitive(list, "__getitem__", &[key], &expression);
                }
                if list.ty == Type::Range
                    && !matches!(subscript.slice().classify(), ast::ExprKind::Slice(_))
                {
                    let index = self.integer_index(subscript.slice())?;
                    return Ok(self.range_index(list, index));
                }
                if let Some(element) = self.types.deque_element(list.ty) {
                    let index = self.integer_index(subscript.slice())?;
                    return Ok(Expr {
                        ty: element,
                        kind: ExprKind::Builtin(
                            Builtin::DequeGet { method: false },
                            vec![list, index],
                        ),
                    });
                }
                if list.ty == Type::BuiltinClass {
                    if self.module_scope && self.graph.modules[self.module].initializer_only {
                        self.graph
                            .deferred_names(self.module, subscript.slice().range());
                    }
                    return Err(self.unsupported_builtin("a runtime generic alias", &subscript));
                }
                if matches!(list.ty, Type::RegexMatch | Type::RegexBytesMatch) {
                    return self.regex_capture(
                        list,
                        "group",
                        imre_ast::ExpressionSequence::Single(subscript.slice()),
                        &subscript,
                    );
                }
                if matches!(
                    self.types.payload(list.ty),
                    Some(Type::RegexMatch | Type::RegexBytesMatch)
                ) {
                    return Err(error(
                        self.source,
                        &subscript,
                        "guard the match subscript with `if match` or `if match is not None`",
                    ));
                }
                if list.ty == Type::Context {
                    return self.context_subscript(list, subscript.slice());
                }
                if list.ty == Type::ModuleNamespace {
                    let key = self.expr_expected(subscript.slice(), Type::Str)?;
                    return Ok(errno::op(
                        ir::ErrnoOperation::Items,
                        Type::ObjectValue,
                        vec![list, key],
                    ));
                }
                if list.ty == Type::CsvRow {
                    return self.csv_field(list, subscript.slice(), true);
                }
                if let Some((index, field)) = self.types.read_only_entries(list.ty) {
                    let key = self.expr_expected(subscript.slice(), index)?;
                    self.check_boxed_mapping_key(&key, &subscript.slice())?;
                    return Ok(read_only_mappings::item(list, key, field));
                }
                if list.ty == Type::ObjectValue {
                    if let ExprKind::Builtin(Builtin::BoxValue, items) = &list.kind
                        && self.types.is_plain_tuple(items[0].ty)
                        && let Some(fields) = self.types.fields(items[0].ty)
                        && let Some(i) =
                            tuple_index::literal_offset(subscript.slice(), fields.len()).flatten()
                    {
                        self.graph
                            .checked_index_read(self.module, subscript.range());
                        let ExprKind::Builtin(_, mut items) = list.kind else {
                            unreachable!()
                        };
                        return Ok(Expr {
                            ty: fields[i],
                            kind: ExprKind::Field(Box::new(items.pop().unwrap()), i),
                        });
                    }
                    let index = self.expr_expected(subscript.slice(), Type::Int)?;
                    // The runtime dispatches this exact integer access to the value's
                    // Python protocol and raises TypeError when it cannot be indexed.
                    self.graph
                        .checked_index_read(self.module, subscript.range());
                    return Ok(Expr {
                        ty: Type::ObjectValue,
                        kind: ExprKind::Builtin(Builtin::ExceptionFieldIndex, vec![list, index]),
                    });
                }
                let list = match list.ty {
                    documents::LIST => self.document_list(list),
                    documents::ANY | documents::SCALAR if !subscript.slice().is_slice_expr() => {
                        let key = self.expr_expected(subscript.slice(), Type::Str)?;
                        return Ok(documents::op(
                            ir::DocumentOp::GetItem,
                            documents::ANY,
                            vec![list, key],
                        ));
                    }
                    Type::Document(_) => self.document_map(list),
                    _ => list,
                };
                if let ast::ExprKind::Slice(slice) = subscript.slice().classify() {
                    return self.slice(list, slice);
                }
                if matches!(list.ty, Type::JsonRoot | Type::JsonValue | Type::JsonObject) {
                    let ast::ExprKind::StringLiteral(key) = subscript.slice().classify() else {
                        let index = self.expr(subscript.slice())?;
                        if matches!(
                            index.ty,
                            Type::Int
                                | Type::Str
                                | Type::StrLiteral(_)
                                | Type::JsonValue
                                | Type::JsonRoot
                        ) {
                            return Ok(Expr {
                                ty: Type::JsonValue,
                                kind: ExprKind::Builtin(Builtin::JsonIndex, vec![list, index]),
                            });
                        }
                        return Err(error(
                            self.source,
                            &expression,
                            "document lookups require an integer, string or parsed key",
                        ));
                    };
                    check_string(key, self.source)?;
                    return Ok(json::select(
                        list,
                        Type::JsonValue,
                        Some(key.value().to_string()),
                        None,
                    ));
                }
                if matches!(list.ty, Type::FloatArray(_)) {
                    let index = self.expr_expected(subscript.slice(), Type::Int)?;
                    return Ok(Expr {
                        ty: Type::Float,
                        kind: ExprKind::Builtin(
                            Builtin::Numeric(ir::NumericOp::Get),
                            vec![list, index],
                        ),
                    });
                }
                if matches!(list.ty, Type::Str | Type::Bytes | Type::ByteArray) {
                    let index = self.expr_expected(subscript.slice(), Type::Int)?;
                    let (ty, builtin) = if list.ty == Type::Str {
                        (Type::Str, Builtin::StringGet)
                    } else {
                        (Type::Int, Builtin::BytesGet)
                    };
                    return Ok(Expr {
                        ty,
                        kind: ExprKind::Builtin(builtin, vec![list, index]),
                    });
                }
                if let Some((key, value)) = self.types.chainmap_entries(list.ty) {
                    let key = self.expr_expected(subscript.slice(), key)?;
                    return Ok(Expr {
                        ty: value,
                        kind: ExprKind::Builtin(Builtin::ChainMapGetItem, vec![list, key]),
                    });
                }
                if let Some((dict, key, value)) = self.optional_plain_dict(list.ty) {
                    // Capture the receiver before the key. A callback in the
                    // key may replace the field but cannot change this handle.
                    // Even on None, key evaluation precedes the TypeError.
                    let mut scope = calls::ArgumentScope::default();
                    let source = scope.hold(self, list);
                    let index = self.expr_expected(subscript.slice(), key)?;
                    let index = scope.hold(self, index);
                    let mapping =
                        Self::require_dict(source, dict, "'NoneType' object is not subscriptable");
                    self.graph
                        .checked_index_read(self.module, subscript.range());
                    return Ok(scope.finish(Expr {
                        ty: value,
                        kind: ExprKind::Builtin(Builtin::DictGet, vec![mapping, index]),
                    }));
                }
                if let Some((key, value)) = self.types.mapping(list.ty) {
                    return self.dict_subscript(list, subscript.slice(), key, value);
                }
                if let Some(item) = self.types.sequence_union_element(list.ty) {
                    let index = self.expr_expected(subscript.slice(), Type::Int)?;
                    let origin =
                        self.fixed_origin(subscript.range(), Some((subscript.value().end(), b'[')));
                    let mut scope = calls::ArgumentScope::default();
                    let source = scope.hold(self, list);
                    let index = scope.hold(self, index);
                    let read =
                        self.sequence_read(&source, item, Some((&index, Some(Box::new(origin)))));
                    return Ok(scope.finish(read));
                }
                if matches!(list.ty, Type::VarTuple(_)) {
                    let (literal, negative) = match subscript.slice().classify() {
                        ast::ExprKind::UnaryOp(u) if u.op() == ast::UnaryOp::USub => {
                            (u.operand(), true)
                        }
                        node => (node.view(), false),
                    };
                    let position = match literal.classify() {
                        ast::ExprKind::NumberLiteral(n) if let ast::Number::Int(v) = &n.value() => {
                            v.to_string()
                                .parse::<i64>()
                                .ok()
                                .and_then(|i| if negative { i.checked_neg() } else { Some(i) })
                        }
                        _ => None,
                    };
                    let element = self
                        .types
                        .display_tuple_index(list.ty, position)
                        .ok_or_else(|| {
                            error(
                                self.source,
                                &subscript.slice(),
                                "this tuple index can select different field types",
                            )
                        })?;
                    let index = self.expr_expected(subscript.slice(), Type::Int)?;
                    return Ok(Expr {
                        ty: element,
                        kind: ExprKind::Builtin(Builtin::TupleIndex, vec![list, index]),
                    });
                }
                if let Some(fields) = self.types.fields(list.ty) {
                    return self.fixed_tuple_item(list, &fields, subscript.slice(), expression);
                }
                let element = self.types.element(list.ty).ok_or_else(|| {
                    error(
                        self.source,
                        &expression,
                        "indexing requires a typed list or fixed tuple",
                    )
                })?;
                let index = self.expr(subscript.slice())?;
                self.expect(Type::Int, index.ty, &expression)?;
                if let ExprKind::Field(tuple, _) = &list.kind
                    && self.types.fields(tuple.ty).is_some()
                    && self.graph.session.has_tuple_spreads(self.module)
                {
                    self.graph
                        .checked_index_read(self.module, subscript.range());
                }
                (
                    element,
                    ExprKind::Builtin(
                        Builtin::ListGet(Some(Box::new(self.fixed_origin(
                            subscript.range(),
                            Some((subscript.value().end(), b'[')),
                        )))),
                        vec![list, index],
                    ),
                )
            }
            ast::ExprKind::Await(awaited) => {
                if !self.asynchronous {
                    return Err(error(
                        self.source,
                        &awaited,
                        "await outside an async function",
                    ));
                }
                if let ast::ExprKind::Call(call) = awaited.value().classify()
                    && self.resolve(call.func()) == Some(Binding::Intrinsic(Intrinsic::Gather))
                {
                    return self.async_gather(call);
                }
                if let ast::ExprKind::Call(call) = awaited.value().classify()
                    && let Some(process) = self.async_process_await(call)?
                {
                    return Ok(process);
                }
                let value = self.expr(awaited.value())?;
                return self.task_await(value, false, &awaited);
            }
            ast::ExprKind::Attribute(attribute) => {
                // Borrow each child once across the protocol and descriptor checks.
                let member_name = attribute.attr().as_str();
                let base_expr = attribute.value();
                if let Some(lexical) = self.super_method_owner
                    && self.class_receiver.is_none()
                    && let Some(proxy) = base_expr.as_call_expr()
                    && proxy.arguments().is_empty()
                    && self.unshadowed_builtin(proxy.func(), "super")
                {
                    return self.super_property(attribute, proxy.func(), lexical);
                }
                if self.graph.modules[self.module].reads_spec_parent(attribute)
                    && !self.names.contains_key("__spec__")
                    && self.graph.reads_implicit(self.module, base_expr)
                    && let Some(parent) = self.graph.module_package(self.module)
                {
                    self.graph.checked_spec_name(self.module, base_expr.range());
                    return Ok(unpacking::string(parent.to_owned()));
                }
                if member_name == "__name__"
                    && let Some(call) = base_expr.as_call_expr()
                    && self.unshadowed_builtin(call.func(), "type")
                    && call.arguments().keywords().is_empty()
                    && let Some([arg @ ast::ExprKind::Name(local)]) = call
                        .arguments()
                        .args()
                        .as_array()
                        .map(|nodes| nodes.map(|node| node.classify()))
                    && let Some(&slot) = self.names.get(local.id())
                    && matches!(
                        self.locals[slot],
                        Type::Exception
                            | Type::ImportException
                            | Type::NamedException(_)
                            | Type::TimeoutExpired
                    )
                {
                    let exception = self.expr_expected(arg.view(), Type::Exception)?;
                    return Ok(Expr {
                        ty: Type::Str,
                        kind: ExprKind::Builtin(Builtin::ExceptionClassName, vec![exception]),
                    });
                }
                if member_name == "__qualname__"
                    && let Some(call) = base_expr.as_call_expr()
                    && self.unshadowed_builtin(call.func(), "type")
                    && let Some([argument]) = call.arguments().args().as_array()
                    && call.arguments().keywords().is_empty()
                    && let Some(slot) = argument
                        .as_name_expr()
                        .and_then(|name| self.names.get(name.id()))
                    && let Some(class) = self
                        .caught_exception(*slot)
                        .and_then(|caught| caught.builtin_class)
                {
                    let exception = self.expr(argument)?;
                    return Ok(partials::after(exception, unpacking::string(class)));
                }
                if self.unsupported_deque_descriptor(attribute) {
                    return Err(self.unsupported_builtin(
                        &format!("collections.deque.{}", member_name),
                        &attribute,
                    ));
                }
                if member_name == "MISSING"
                    && base_binding == Some(Binding::Intrinsic(Intrinsic::ContextToken))
                {
                    return Ok(contextvars::op(
                        ir::ContextOperation::Missing,
                        Type::ContextMissing,
                        vec![],
                    ));
                }
                if matches!(member_name, "machinery" | "metadata" | "util")
                    && base_binding
                        == Some(Binding::IntrinsicModule(
                            crate::modules::IntrinsicModule::Importlib,
                        ))
                    && binding.is_none()
                {
                    return Err(error(
                        self.source,
                        &attribute,
                        &format!(
                            "import importlib.{} before reading the {} attribute",
                            attribute.attr(),
                            attribute.attr()
                        ),
                    ));
                }
                if let Some(class) = self.local_class(base_expr)? {
                    let value = match member_name {
                        "__name__" => class.name.as_str(),
                        "__qualname__" => class.qualname.as_str(),
                        "__module__" => self.runtime_module_name(self.module),
                        _ => {
                            return Err(error(
                                self.source,
                                &attribute,
                                "local class attribute requires supported native metadata",
                            ));
                        }
                    };
                    return Ok(unpacking::string(value));
                }
                if base_binding == Some(Binding::Intrinsic(Intrinsic::SysFlags))
                    && let Some(flag) = self.command_flag(attribute)?
                {
                    return Ok(flag);
                }
                if matches!(member_name, "__module__" | "__qualname__" | "__name__")
                    && let Some(owner) = base_expr.as_attribute_expr()
                    && owner.attr().as_str() == "__class__"
                {
                    let receiver = self.expr(owner.value())?;
                    if matches!(receiver.ty, Type::PythonAst(_)) && member_name == "__name__" {
                        return Ok(python_ast::class_name(receiver));
                    }
                    if self.types.is_line_stream(receiver.ty) {
                        return Ok(self.stream_class_text(receiver, member_name == "__module__"));
                    }
                    if let Type::Class(base) = receiver.ty
                        && !self.unittest_case(base)
                    {
                        let value = self.instance_class(base, receiver, owner)?;
                        return Ok(Self::class_name_part(value, attribute));
                    }
                    if let Some(text) = self.testcase_class_text(receiver, attribute)? {
                        return Ok(text);
                    }
                }
                if base_binding == Some(Binding::Intrinsic(Intrinsic::StructTime)) {
                    return self.struct_time_class_field(attribute);
                }
                if matches!(
                    (base_binding, member_name),
                    (
                        Some(Binding::Intrinsic(Intrinsic::SplitResult { bytes: false })),
                        "_encoded_counterpart"
                    ) | (
                        Some(Binding::Intrinsic(Intrinsic::SplitResult { bytes: true })),
                        "_decoded_counterpart"
                    )
                ) {
                    return Err(
                        self.unsupported_builtin("urllib.parse result counterpart", &attribute)
                    );
                }
                if let Some((origin, declaration)) = self.namedtuple_factory(base_binding) {
                    if matches!(origin, crate::types::TupleOrigin::Declaration(_))
                        && declaration.fields.iter().any(|field| field == member_name)
                    {
                        return Err(
                            self.unsupported_builtin("namedtuple field descriptor", &attribute)
                        );
                    }
                    return self.namedtuple_class_attribute(attribute, &declaration);
                }
                if let Some(method) = ir::StrDescriptor::named(member_name)
                    && self.unshadowed_builtin(base_expr, "str")
                {
                    return Ok(inspect::descriptor(method));
                }
                if member_name == "join" && self.unshadowed_builtin(base_expr, "str") {
                    return Ok(self.string_join_value(None));
                }
                if let Some(Binding::Intrinsic(
                    stream @ (Intrinsic::Stdin | Intrinsic::OriginalStdout | Intrinsic::Stderr),
                )) = base_binding
                    && matches!(member_name, "encoding" | "errors")
                {
                    let descriptor = match stream {
                        Intrinsic::Stdin => 0,
                        Intrinsic::OriginalStdout => 1,
                        Intrinsic::Stderr => 2,
                        _ => unreachable!(),
                    };
                    return Ok(Expr {
                        ty: Type::Str,
                        kind: ExprKind::Builtin(
                            Builtin::SysStreamText {
                                descriptor,
                                errors: member_name == "errors",
                            },
                            vec![],
                        ),
                    });
                }
                if let Some(class) = self.class_reference_with_binding(base_expr, || base_binding) {
                    if let Some(member) = self.enum_member(class, member_name) {
                        return Ok(member);
                    }
                    return self.class_attribute(attribute, class, None, None);
                }
                // Read through a bound binary method without exposing its
                // erased context as an arbitrary Python object.
                if member_name == "name"
                    && let ast::ExprKind::Attribute(owner) = base_expr.classify()
                    && owner.attr().as_str() == "__self__"
                    && let ast::ExprKind::Name(name) = owner.value().classify()
                    && let Some(&slot) = self.names.get(name.id())
                    && self.locals[slot] == self.types.callable(vec![], Type::Bytes)
                    // A retained source method uses ordinary typed __self__
                    // access, including fields and descriptors on the owner.
                    && !self.narrowed.contains_key(&slot)
                {
                    let reader = self.expr(owner.value())?;
                    return Ok(Expr {
                        ty: Type::Str,
                        kind: ExprKind::Builtin(Builtin::BinaryReaderName, vec![reader]),
                    });
                }
                let receiver = self.expr(base_expr)?;
                if receiver.ty == Type::ExceptionClass && member_name == "__name__" {
                    return Ok(Expr {
                        ty: Type::Str,
                        kind: ExprKind::Builtin(Builtin::ExceptionClassName, vec![receiver]),
                    });
                }
                if matches!(receiver.ty, Type::NullContext(_)) && member_name == "enter_result" {
                    return Ok(self.null_result(receiver));
                }
                if let Type::BinaryStruct(id) = receiver.ty {
                    return self.binary_struct_member(attribute, receiver, id);
                }
                if matches!(receiver.ty, Type::RegexPattern | Type::RegexBytesPattern) {
                    let member = match member_name {
                        "pattern" => Some((
                            if receiver.ty == Type::RegexBytesPattern {
                                Type::Bytes
                            } else {
                                Type::Str
                            },
                            Builtin::RegexSpelling,
                        )),
                        "flags" => Some((Type::Int, Builtin::RegexFlags)),
                        _ => None,
                    };
                    if let Some((ty, member)) = member {
                        return Ok(Expr {
                            ty,
                            kind: ExprKind::Builtin(member, vec![receiver]),
                        });
                    }
                }
                if self.types.payload(receiver.ty).unwrap_or(receiver.ty) == Type::Unrepresented {
                    return Err(self.unsupported_builtin(member_name, &attribute));
                }
                if receiver.ty == Type::Float && matches!(member_name, "real" | "imag") {
                    if member_name == "real" {
                        return Ok(receiver);
                    }
                    let zero = Expr {
                        ty: Type::Float,
                        kind: ExprKind::Float(0.0),
                    };
                    return Ok(self.evaluated_receiver(Some(receiver), zero));
                }
                if let Type::Class(base) = receiver.ty
                    && member_name == "__class__"
                {
                    return self.instance_class(base, receiver, attribute);
                }
                if let Type::WeakProxy(class) = receiver.ty
                    && member_name == "__class__"
                {
                    return self.dispatch_record(
                        class,
                        Self::weak_target(receiver),
                        &attribute,
                        |checker, layout, _| Ok(checker.record_class_object(layout)),
                    );
                }
                if let Some(layout) = self.types.dispatcher(receiver.ty)
                    && let Some(value) = self.dispatch_attribute(&receiver, layout, attribute)
                {
                    return Ok(value);
                }
                if let Some(wrapped) = self.callable_attribute(&receiver, attribute)? {
                    return Ok(wrapped);
                }
                let receiver = self.class_object_view(receiver);
                if let Some(ty) = self.function_list(receiver.ty, member_name) {
                    return Ok(Expr {
                        ty,
                        kind: ExprKind::Builtin(
                            Builtin::Typing(ir::TypingOperation::GetList),
                            vec![receiver, unpacking::string(member_name)],
                        ),
                    });
                }
                if self.types.has_reflected_functions()
                    && matches!(
                        receiver.ty,
                        Type::FunctionRef | Type::FunctionValue | Type::Callable(_)
                    )
                {
                    let name = member_name;
                    if name == "__doc__" {
                        return Ok(Expr {
                            ty: self.types.optional(Type::Str),
                            kind: ExprKind::Builtin(
                                Builtin::Typing(ir::TypingOperation::Doc),
                                vec![receiver],
                            ),
                        });
                    }
                    if let Some(index) = typing::attribute_index(name) {
                        return Ok(Expr {
                            ty: Type::Str,
                            kind: ExprKind::Builtin(
                                Builtin::Typing(ir::TypingOperation::Attr(index)),
                                vec![receiver],
                            ),
                        });
                    }
                }
                if matches!(receiver.ty, Type::AnnotationValue(_)) {
                    return self.annotation_attribute(receiver, attribute);
                }
                if let Type::ChainMap(id) = receiver.ty
                    && member_name == "maps"
                {
                    return Ok(Expr {
                        ty: self.types.list(Type::Dict(id)),
                        kind: ExprKind::Builtin(Builtin::ChainMapMaps, vec![receiver]),
                    });
                }
                if receiver.ty == Type::SourceModule
                    && let Some(field) = self.source_metadata(member_name, vec![receiver.clone()])
                {
                    return Ok(field);
                }
                if member_name == "default_factory"
                    && self.types.is_default_sequence_dict(receiver.ty)
                {
                    return self.default_factory(receiver, attribute);
                }
                if let Type::ForwardRef(layout) = receiver.ty {
                    return self.forward_ref_attribute(layout, receiver, attribute);
                }
                if let Some(field) = self.partial_attribute(&receiver, member_name) {
                    return Ok(field);
                }
                if let Type::Placeholder(kind) = receiver.ty {
                    let result = match (kind, member_name) {
                        (ir::PlaceholderKind::Value, "__class__") => {
                            partials::singleton(ir::PlaceholderKind::Class)
                        }
                        (ir::PlaceholderKind::Class, "__class__") => {
                            annotations::builtin_type("type").unwrap()
                        }
                        (ir::PlaceholderKind::Class, "__name__" | "__qualname__") => {
                            unpacking::string("_PlaceholderType")
                        }
                        (ir::PlaceholderKind::Class, "__module__") => {
                            unpacking::string("functools")
                        }
                        _ => {
                            return Err(error(
                                self.source,
                                &attribute,
                                "unsupported Placeholder attribute",
                            ));
                        }
                    };
                    return Ok(partials::after(receiver, result));
                }
                if let Type::CmpKey(frame, bound) = receiver.ty
                    && member_name == "obj"
                {
                    return Ok(self.cmp_key_obj(receiver, frame, bound));
                }
                if receiver.ty == Type::BuiltinClass
                    && matches!(member_name, "__name__" | "__qualname__" | "__module__")
                {
                    return Ok(Self::class_name_part(receiver, attribute));
                }
                if let Type::StrDescriptor(method) = receiver.ty {
                    return self.descriptor_attribute(receiver, method, attribute);
                }
                if receiver.ty == Type::SysImplementation {
                    let index = crate::version::IMPLEMENTATION
                        .iter()
                        .position(|&name| name == member_name)
                        .ok_or_else(|| {
                            error(
                                self.source,
                                &attribute,
                                "unknown sys.implementation attribute",
                            )
                        })?;
                    return Ok(Expr {
                        ty: crate::version::implementation_fields(self.types)[index],
                        kind: ExprKind::Field(Box::new(receiver), index),
                    });
                }
                if let Some(field) = self.url_property(&receiver, member_name) {
                    return Ok(field);
                }
                if let Some(declaration) = self.types.tuple_metadata(receiver.ty) {
                    if self.types.time_attributes(receiver.ty).is_some() {
                        return self.struct_time_field(receiver, attribute, &declaration);
                    }
                    if self.types.is_stat_result(receiver.ty) {
                        return self.stat_result_attribute(receiver, attribute, &declaration);
                    }
                    if let Some(class) = self.tuple_class(receiver.ty)
                        && self.has_property(class, member_name)
                    {
                        return self.class_attribute(attribute, class, Some(receiver), None);
                    }
                    return self.namedtuple_instance_attribute(attribute, receiver, &declaration);
                }
                if receiver.ty == Type::Str && member_name == "join" {
                    return Ok(self.string_join_value(Some(receiver)));
                }
                if matches!(
                    receiver.ty,
                    Type::Str | Type::StrLiteral(_) | Type::StrEnum(_)
                ) && imre_ast::strings::STR_METHODS.contains(&member_name)
                {
                    return Err(
                        self.unsupported_builtin(&format!("bound str.{}", member_name), &attribute)
                    );
                }
                if matches!(
                    receiver.ty,
                    Type::BinaryIO
                        | Type::BytesIO
                        | Type::TextIO
                        | Type::TextWrapper
                        | Type::StringIO
                ) && member_name == "readline"
                {
                    return self.readline_value(receiver, attribute);
                }
                if receiver.ty == Type::JsonDecoder && member_name == "decode" {
                    return self.json_load_callable(Some(receiver), None, &attribute);
                }
                if member_name == "reverse" && self.types.element(receiver.ty).is_some() {
                    let receiver = self.mutation_receiver(receiver, &attribute)?;
                    return Ok(self.builtin_callable(
                        Some(receiver),
                        Builtin::ListReverse,
                        Vec::new(),
                        Type::None,
                    ));
                }
                if matches!(member_name, "keys" | "values" | "items")
                    && self.types.mapping(receiver.ty).is_some()
                {
                    return Err(
                        self.unsupported_builtin("bound dictionary view method", &attribute)
                    );
                }
                if let Some(element) = self.types.deque_element(receiver.ty) {
                    return self.deque_attribute(attribute, receiver, element);
                }
                if member_name == "args"
                    && let Some(class) = self.exception_argument_owner(receiver.ty)
                {
                    let field =
                        self.classes.declarations.definitions[class].exception_argument_slot();
                    if self.exception_tuple_slot(class) {
                        // Retain the general tuple view (including identity,
                        // repr and heterogeneous indexing) until a consumer
                        // proves it can use the concrete payload directly.
                        return Ok(Expr {
                            ty: self.classes.fields[class][field],
                            kind: ExprKind::Field(
                                Box::new(Self::exception_record(receiver)),
                                field,
                            ),
                        }
                        .into_object_value());
                    }
                    let message = Expr {
                        ty: self.types.optional(Type::Str),
                        kind: ExprKind::Field(Box::new(Self::exception_record(receiver)), field),
                    };
                    return Ok(Expr {
                        ty: self.types.tuple(vec![Type::Str]),
                        kind: ExprKind::Tuple(vec![Expr {
                            ty: Type::Str,
                            kind: ExprKind::Unwrap(Box::new(message)),
                        }]),
                    });
                }
                if member_name == "__traceback__"
                    && matches!(
                        receiver.ty,
                        Type::Exception
                            | Type::ImportException
                            | Type::TimeoutExpired
                            | Type::NamedException(_)
                    )
                {
                    return Err(self.unsupported_builtin("exception.__traceback__", &attribute));
                }
                let receiver = if matches!(member_name, "__cause__" | "__suppress_context__")
                    && matches!(receiver.ty, Type::NamedException(_))
                {
                    self.coerce(receiver, Type::Exception, &attribute)?
                } else {
                    Self::exception_record(receiver)
                };
                let receiver = self.checked_record_receiver(Self::weak_target(receiver), attribute);
                if let Some(value) = self.proxy_buffer(&receiver, member_name)? {
                    return Ok(value);
                }
                let receiver = match self.select_stream_member(receiver, attribute, None)? {
                    std::ops::ControlFlow::Break(value) => return Ok(value),
                    std::ops::ControlFlow::Continue(receiver) => receiver,
                };
                if let Some(name) = self.erased_enum_name(&receiver, attribute) {
                    return Ok(name);
                }
                if let Type::IntEnum(class) | Type::StrEnum(class) | Type::Enum(class) = receiver.ty
                {
                    match member_name {
                        "name" => {
                            return Ok(Expr {
                                ty: Type::Str,
                                kind: ExprKind::Builtin(Builtin::StrEnumName, vec![receiver]),
                            });
                        }
                        "value"
                            if self.classes.declarations.definitions[class]
                                .enum_members
                                .as_ref()
                                .is_some_and(|members| members.object_values) =>
                        {
                            return Ok(Expr {
                                ty: Type::PlainObject,
                                kind: ExprKind::Builtin(Builtin::EnumObject, vec![receiver]),
                            });
                        }
                        "value"
                            if self.classes.declarations.definitions[class]
                                .enum_members
                                .as_ref()
                                .is_some_and(|members| members.plain_integer()) =>
                        {
                            return Ok(Expr {
                                ty: Type::Int,
                                kind: ExprKind::Builtin(Builtin::IntEnumValue, vec![receiver]),
                            });
                        }
                        "value" if matches!(receiver.ty, Type::IntEnum(_)) => {
                            return Ok(Self::enum_integer(receiver));
                        }
                        "phrase"
                            if matches!(receiver.ty, Type::IntEnum(_))
                                && self.classes.declarations.definitions[class]
                                    .enum_members
                                    .as_ref()
                                    .is_some_and(|members| members.http.is_some()) =>
                        {
                            return Ok(Expr {
                                ty: Type::Str,
                                kind: ExprKind::Builtin(Builtin::HttpEnumPhrase, vec![receiver]),
                            });
                        }
                        "description"
                            if self.classes.declarations.definitions[class]
                                .enum_members
                                .as_ref()
                                .is_some_and(|m| m.http.is_some()) =>
                        {
                            return Ok(Expr {
                                ty: Type::Str,
                                kind: ExprKind::Builtin(
                                    Builtin::HttpEnumDescription,
                                    vec![receiver],
                                ),
                            });
                        }
                        "value" => {
                            return Ok(Expr {
                                ty: Type::Str,
                                kind: ExprKind::Builtin(Builtin::StrEnumValue, vec![receiver]),
                            });
                        }
                        _ => return self.class_attribute(attribute, class, Some(receiver), None),
                    }
                }
                if receiver.ty == Type::NativeModule {
                    return Ok(self.errno_attribute(receiver, member_name));
                }
                if matches!(receiver.ty, Type::ZipFile | Type::ZipInfo) {
                    return self.zip_attribute(receiver, attribute);
                }
                if receiver.ty == Type::Thread {
                    return self.thread_attribute(receiver, attribute);
                }
                if let Type::ModuleSpec(id) = receiver.ty {
                    return self.module_spec_attribute(receiver, id, attribute);
                }
                if let Type::SimpleNamespace(id) = receiver.ty {
                    return self.namespace_attribute(receiver, id, attribute);
                }
                if matches!(receiver.ty, Type::CsvReader(_)) && member_name == "line_num" {
                    return Ok(Expr {
                        ty: Type::Int,
                        kind: ExprKind::Builtin(Builtin::CsvLineNumber, vec![receiver]),
                    });
                }
                if receiver.ty == Type::CodecInfo && member_name == "name" {
                    return Ok(Expr {
                        ty: Type::Str,
                        kind: ExprKind::Builtin(Builtin::CodecName, vec![receiver]),
                    });
                }
                if receiver.ty == Type::CodecInfo && member_name == "streamwriter" {
                    return Ok(codecs::writer(
                        ir::WriterOperation::Class,
                        Type::CodecWriterClass,
                        vec![receiver],
                    ));
                }
                if matches!(receiver.ty, Type::CodecWriterClass | Type::CodecWriter) {
                    let (op, ty) = match (receiver.ty, member_name) {
                        (_, "encoding") => (ir::WriterOperation::Encoding, Type::Str),
                        (Type::CodecWriter, "errors") => (ir::WriterOperation::Errors, Type::Str),
                        (Type::CodecWriter, "stream") => {
                            (ir::WriterOperation::Stream, Type::BinaryIO)
                        }
                        _ => {
                            return Err(error(
                                self.source,
                                &attribute,
                                "unsupported stream writer attribute",
                            ));
                        }
                    };
                    return Ok(codecs::writer(op, ty, vec![receiver]));
                }
                if receiver.ty == Type::Hash {
                    return self.hash_attribute(receiver, attribute);
                }
                if receiver.ty == Type::JsonDecoder && member_name == "memo" {
                    return Ok(Expr {
                        ty: self.types.dict(Type::Str, Type::Str),
                        kind: ExprKind::Builtin(Builtin::JsonDecoderMemo, vec![receiver]),
                    });
                }
                if calendar::unsupported_member(receiver.ty, member_name)
                    || calendar::date_isoformat(receiver.ty, member_name)
                {
                    return Err(self.unsupported_builtin("datetime instance member", &attribute));
                }
                if let Type::Calendar(kind) = receiver.ty {
                    return self.calendar_attribute(kind, receiver, attribute);
                }
                if matches!(receiver.ty, Type::TimedFileHandler | Type::ClockTime) {
                    return self.timed_attribute(receiver, attribute);
                }
                if receiver.ty == Type::LogFormatter {
                    return self.formatter_attr(receiver, attribute);
                }
                if receiver.ty == Type::LogRecord {
                    return self.log_record_field(receiver, attribute);
                }
                if let Type::PythonAst(shape) = receiver.ty {
                    let read = self.python_ast_attribute(shape, receiver, attribute)?;
                    return Ok(self.syntax_projection(attribute, read));
                }
                if let Type::Patch(kind) = receiver.ty {
                    return self.patch_attribute(kind, receiver, attribute);
                }
                if receiver.ty == Type::LogManager {
                    return self.log_manager_attribute(receiver, attribute);
                }
                if receiver.ty == Type::Logger {
                    return self.logger_attribute(receiver, attribute);
                }
                if receiver.ty.is_path() {
                    return self.path_attribute(receiver, attribute);
                }
                if matches!(receiver.ty, Type::AsyncProcess(_)) {
                    return self.async_returncode(receiver, attribute);
                }
                if matches!(receiver.ty, Type::Popen(..) | Type::ActivePopen) {
                    return self.popen_attribute(receiver, attribute);
                }
                if matches!(receiver.ty, Type::CompletedProcess(..)) {
                    return self.process_attribute(receiver, attribute);
                }
                if matches!(
                    receiver.ty,
                    Type::Exception | Type::ImportException | Type::TimeoutExpired
                ) {
                    if receiver.ty == Type::Exception
                        && matches!(
                            member_name,
                            "encoding" | "object" | "start" | "end" | "reason"
                        )
                    {
                        return Err(
                            self.unsupported_builtin("Unicode exception attributes", &attribute)
                        );
                    }
                    if member_name == "args"
                        && let ExprKind::Local(slot) = receiver.kind
                        && let Some(issue) = self
                            .caught_exception(slot)
                            .and_then(|caught| caught.fields.tree_issue)
                    {
                        return Ok(Expr {
                            ty: self.types.tuple(vec![self.types.list(issue)]),
                            kind: ExprKind::Builtin(
                                Builtin::process(ir::ProcessOperation::TreeErrorArgs),
                                vec![receiver],
                            ),
                        });
                    }
                    let (ty, builtin) = match member_name {
                        "characters_written" => (
                            Type::Int,
                            Builtin::process(ir::ProcessOperation::OsErrorField(4)),
                        ),
                        name @ ("errno" | "strerror" | "filename" | "filename2") => {
                            let (index, ty) = match name {
                                "errno" => (0, Type::Int),
                                "strerror" => (1, Type::Str),
                                _ => (
                                    if name == "filename" { 2 } else { 3 },
                                    self.types.filename(),
                                ),
                            };
                            (
                                self.types.optional(ty),
                                Builtin::process(ir::ProcessOperation::OsErrorField(index)),
                            )
                        }
                        field @ ("args" | "msg" | "name" | "path" | "name_from")
                            if receiver.ty == Type::ImportException =>
                        {
                            (
                                Type::ObjectValue,
                                Builtin::ImportErrorField(match field {
                                    "args" => 0,
                                    "msg" => 1,
                                    "name" => 2,
                                    "path" => 3,
                                    _ => 4,
                                }),
                            )
                        }
                        "value" if receiver.ty == Type::Exception => {
                            return Err(self.unsupported_builtin("an iterator result", &attribute));
                        }
                        "args" => (Type::ObjectValue, Builtin::ExceptionArgs),
                        "code" => (Type::ObjectValue, Builtin::SystemExitCode),
                        "msg" => (Type::Str, Builtin::DiagnosticField(0)),
                        "doc" => (Type::Str, Builtin::DiagnosticField(1)),
                        "pos" => (Type::Int, Builtin::DiagnosticField(2)),
                        "lineno" => (Type::Int, Builtin::DiagnosticField(3)),
                        "offset" => (Type::Int, Builtin::DiagnosticField(5)),
                        "colno" => (Type::Int, Builtin::DiagnosticField(4)),
                        "__cause__" => (
                            self.types.optional(Type::Exception),
                            Builtin::ExceptionCause,
                        ),
                        "__suppress_context__" => (Type::Bool, Builtin::ExceptionSuppressContext),
                        _ => if receiver.ty == Type::TimeoutExpired {
                            self.timeout_error_field(attribute)?
                        } else {
                            self.process_error_field(&receiver, attribute)
                        }
                        .ok_or_else(|| {
                            error(self.source, &attribute, "unsupported exception attribute")
                        })?,
                    };
                    return Ok(Expr {
                        ty,
                        kind: ExprKind::Builtin(builtin, vec![receiver]),
                    });
                }
                if let Some(value) = self.context_attribute(&receiver, member_name) {
                    return Ok(value);
                }
                if receiver.ty == Type::TextWrapper
                    && let Some(value) = self.wrapper_attribute(&receiver, member_name)
                {
                    return Ok(value);
                }
                if receiver.ty == Type::StringIO
                    && let Some(value) = self.string_io_attribute(&receiver, member_name)
                {
                    return Ok(value);
                }
                if matches!(member_name, "buffer" | "write_through" | "line_buffering")
                    && self.types.payload(receiver.ty).unwrap_or(receiver.ty) == Type::TextIO
                {
                    return Err(self.unsupported_builtin("text stream buffer", &attribute));
                }
                if matches!(member_name, "encoding" | "errors")
                    && matches!(
                        self.types.payload(receiver.ty).unwrap_or(receiver.ty),
                        Type::TextIO | Type::TextOutput
                    )
                {
                    return Ok(Expr {
                        ty: self.types.optional(Type::Str),
                        kind: ExprKind::Builtin(
                            Builtin::TextMetadata {
                                errors: member_name == "errors",
                            },
                            vec![self.optional_stream(receiver, member_name)],
                        ),
                    });
                }
                if self.types.is_io_union(receiver.ty)
                    && matches!(member_name, "closed" | "encoding" | "errors")
                {
                    return Ok(self.io_operation(receiver, member_name, None).unwrap());
                }
                if receiver.ty == Type::TextOutput && member_name == "closed" {
                    let file = Expr {
                        ty: Type::TextIO,
                        kind: ExprKind::Builtin(
                            Builtin::Logging(ir::LogOperation::StreamFile),
                            vec![receiver],
                        ),
                    };
                    return Ok(Expr {
                        ty: Type::Bool,
                        kind: ExprKind::Builtin(Builtin::TextClosed, vec![file]),
                    });
                }
                if matches!(
                    receiver.ty,
                    Type::TextIO
                        | Type::TextWrapper
                        | Type::StringIO
                        | Type::BinaryIO
                        | Type::BytesIO
                ) && member_name == "closed"
                {
                    return Ok(Expr {
                        ty: Type::Bool,
                        kind: ExprKind::Builtin(
                            if receiver.ty == Type::TextIO {
                                Builtin::FileQuery(ir::FileQuery::Closed)
                            } else {
                                Builtin::TextClosed
                            },
                            vec![receiver],
                        ),
                    });
                }
                if matches!(member_name, "object" | "multiple")
                    && let Type::Class(class) = receiver.ty
                    && self.bundled_mock_class(class, "_PatchFactory")
                {
                    return Err(self.unsupported_builtin(
                        &format!("unittest.mock.patch.{}", member_name),
                        &attribute,
                    ));
                }
                if matches!(member_name, "args" | "kwargs") && self.mock_call_record(receiver.ty) {
                    return Err(self.unsupported_builtin("unittest.mock call tuple", &attribute));
                }
                let receiver = match self.record_member(receiver, attribute)? {
                    std::ops::ControlFlow::Break(value) => return Ok(value),
                    std::ops::ControlFlow::Continue(receiver) => receiver,
                };
                if let Type::Class(class) = receiver.ty
                    && self.native_mock(class)
                    && !Self::mock_state_member(member_name)
                    && !self.classes.declarations.definitions[class]
                        .fields
                        .iter()
                        .any(|field| field.name == member_name)
                {
                    return self.mock_child(class, receiver, attribute);
                }
                if let Some(bound) = self.bound_unittest_assertion(attribute, &receiver) {
                    return Ok(bound);
                }
                if matches!(base_binding, Some(Binding::Module(_)))
                    && let Some(Binding::Definition(definition)) = binding
                    && self.classes.declarations.ids.contains_key(&definition)
                {
                    return Err(self.classified_error(
                        Kind::UnsupportedRepresentation,
                        &attribute,
                        "this definition cannot be passed as a value. Call it directly",
                    ));
                }
                if receiver.ty == Type::BuiltinClass
                    && imre_ast::strings::STR_METHODS.contains(&member_name)
                    && self.graph.session.is_known_class(
                        self.module,
                        base_expr,
                        ty_python_semantic::types::KnownClass::Str,
                    )
                {
                    return Err(self.unsupported_builtin("str method descriptor", &attribute));
                }
                let (receiver, field, ty) = self
                    .field_value(attribute, receiver)
                    .map_err(|err| self.describe_missing_member(expression, err))?;
                return Ok(self.loaded_field(attribute, receiver, field, ty));
            }
            ast::ExprKind::Call(_) | ast::ExprKind::BinOp(_) => {
                unreachable!("dispatched by typed_expr")
            }
            ast::ExprKind::Generator(_) => {
                return Err(error(
                    self.source,
                    &expression,
                    "consume this generator expression directly or assign a fresh function local used only by the next generator, for loop, sum, any, or all",
                ));
            }
            ast::ExprKind::Yield(_) | ast::ExprKind::YieldFrom(_) => {
                return Err(error(
                    self.source,
                    &expression,
                    "this yield cannot be compiled natively. Return a typed list or use a supported generator loop",
                )
                .classify(Kind::UnsupportedRepresentation));
            }
            _ => {
                return Err(error(
                    self.source,
                    &expression,
                    "unsupported expression in the Imre subset",
                ));
            }
        };
        let kind = match kind {
            ExprKind::Builtin(Builtin::RaiseException, mut operands) => {
                let exception = operands
                    .pop()
                    .expect("a failing expression carries an exception");
                operands.push(self.exception_origin(exception, &expression));
                ExprKind::Builtin(Builtin::RaiseException, operands)
            }
            kind => kind,
        };
        Ok(Expr { ty, kind })
    }

    fn call(&mut self, mut call: ast::ExprCall<'_>) -> Result<Expr, String> {
        if let Some(value) = self.class_local_call(call)? {
            return Ok(value);
        }
        if self.unshadowed_builtin(call.func(), "range") {
            return self.range_value(call);
        }
        if self.unshadowed_builtin(call.func(), "__import__")
            && call
                .arguments()
                .find_argument_value("name", 0)
                .is_some_and(|name| !matches!(name.classify(), ast::ExprKind::StringLiteral(_)))
        {
            return Err(self.unsupported_builtin("__import__", &call));
        }
        if let Some(name) = self.os_function_lookup(call.func()) {
            return self.credential_call(call, name);
        }
        if let Some(value) = self.os_flag_lookup(call)? {
            return Ok(value);
        }
        if self.unshadowed_builtin(call.func(), "getattr")
            && call.arguments().keywords().is_empty()
            && let Some(([owner, key], default)) = imre_ast::optional_tail(call.arguments().args())
            && let Some(key) = key.as_string_literal_expr()
            && default.is_none_or(|v| v.is_none_literal_expr())
            && self.resolve(owner)
                == Some(Binding::IntrinsicModule(
                    crate::modules::IntrinsicModule::Sys,
                ))
            && let Some(Binding::Intrinsic(
                symbol @ (Intrinsic::SysBaseExecutable
                | Intrinsic::SysPrefix
                | Intrinsic::SysBasePrefix),
            )) = crate::modules::IntrinsicModule::Sys.symbol(key.value().to_str())
        {
            return self.installation_path(symbol, &call);
        }
        if self.unshadowed_builtin(call.func(), "getattr")
            && call.arguments().keywords().is_empty()
            && let Some(([owner, key], _)) = imre_ast::optional_tail(call.arguments().args())
            && let Some(key) = key.as_string_literal_expr()
            && self.resolve(owner)
                == Some(Binding::IntrinsicModule(
                    crate::modules::IntrinsicModule::Time,
                ))
            && let Some(Binding::Intrinsic(Intrinsic::Named(export))) =
                crate::modules::IntrinsicModule::Time.symbol(key.value().to_str())
        {
            return Err(self.unsupported_builtin(export, &call));
        }
        if let Some(method) = self.unsupported_descriptor(call.func()) {
            if matches!(method, "re.Pattern.findall" | "re.Pattern.split") {
                return self.compiled_regex_collection(call, method == "re.Pattern.split", method);
            }
            return Err(self.unsupported_builtin(method, &call));
        }
        if let Some(local) = self.local_class(call.func())?
            && let Some(base) = local.base
            && !local.abstract_methods.is_empty()
        {
            let message = mapping_abc::abstract_message(&local.name, &local.abstract_methods);
            return self.abstract_class_call(base, call, message);
        }
        if let Some(value) = self.literal_attrgetter_call(call)? {
            return Ok(value);
        }
        if let Some(method) = self.request_method_lookup(call)? {
            return Ok(method);
        }

        if self.unshadowed_builtin(call.func(), "hex") {
            return self.hex_call(call);
        }
        if let Some(name) = self.unsupported_builtin_callable(call.func()) {
            return Err(self.unsupported_builtin(name, &call));
        }
        let binding = self.resolve(call.func());
        self.check_module_member(call.func(), binding, |receiver| self.resolve(receiver))?;
        if let Some(Binding::Value(definition)) = binding
            && self.graph.identity_lambda(definition)
        {
            if let Some([arg]) = call.arguments().args().as_array()
                && !arg.is_starred_expr()
                && call.arguments().keywords().is_empty()
            {
                self.binding_reads.get_mut().insert(definition);
                return self.expr(arg);
            }
            return Err(error(
                self.source,
                &call,
                "a module identity lambda requires one positional argument",
            ));
        }
        if binding == Some(Binding::Intrinsic(Intrinsic::BuiltinsAscii)) {
            return self.ascii_call(call);
        }
        if let Some(registration) = self.immediate_registration(call)? {
            return Ok(registration);
        }
        if self.unshadowed_builtin(call.func(), "object")
            && call.arguments().args().is_empty()
            && call.arguments().keywords().is_empty()
        {
            return Ok(Expr {
                ty: Type::PlainObject,
                kind: ExprKind::Builtin(Builtin::NewPlainObject, vec![]),
            });
        }
        // A method result becomes the next receiver before its arguments are
        // evaluated. Check such chains in that order without retaining a full
        // expression and call-dispatch frame for every intermediate receiver.
        // Every queued call has already been checked for a static binding.
        let terminal = call;
        let mut chain = Vec::new();
        while binding.is_none()
            && let ast::ExprKind::Attribute(method) = call.func().classify()
            && let ast::ExprKind::Call(inner) = method.value().classify()
            && inner.func().is_attribute_expr()
            && self.resolve(inner.func()).is_none()
            && !call
                .arguments()
                .args()
                .iter()
                .any(ast::Expr::is_starred_expr)
            && call
                .arguments()
                .keywords()
                .iter()
                .all(|kw| kw.arg().is_some())
        {
            chain.push(call);
            call = inner;
        }
        let mut value = self.call_with_binding(call, None, binding)?;
        for call in chain.into_iter().rev() {
            if matches!(value.ty, Type::StrLiteral(_)) {
                value = literals::view(value, Type::Str);
            }
            if sqlite::cursor(&value) {
                value = self.sqlite_fetch(value, call)?;
                continue;
            }
            value = self.call_with_binding(call, Some(value), None)?;
        }
        if sqlite::cursor(&value) && self.discarded_result != Some(terminal.range()) {
            return Err(error(self.source, &terminal, sqlite::CURSOR));
        }
        Ok(value)
    }

    fn call_on(&mut self, call: ast::ExprCall<'_>, receiver: Option<Expr>) -> Result<Expr, String> {
        let binding = self.resolve(call.func());
        self.call_with_binding(call, receiver, binding)
    }

    fn call_with_binding(
        &mut self,
        call: ast::ExprCall<'_>,
        mut receiver: Option<Expr>,
        binding: Option<Binding>,
    ) -> Result<Expr, String> {
        if binding == Some(Binding::Intrinsic(Intrinsic::BuiltinsLen))
            || self.graph.mutable_builtin_len && self.unshadowed_builtin(call.func(), "len")
        {
            let callable = self.builtin_len();
            return self.invoke(call, callable);
        }
        if receiver.is_none()
            && let ast::ExprKind::Call(config) = call.func().classify()
            && self.resolve(config.func()) == Some(Binding::Intrinsic(Intrinsic::Wraps))
        {
            return self.apply_wraps(config, call);
        }
        if receiver.is_none()
            && binding == Some(Binding::Intrinsic(Intrinsic::DefaultDict))
            && self.default_list_factory(call)
            && !self.local_collection_root(call.func())
        {
            return Err(error(
                self.source,
                &call,
                "cannot infer defaultdict(list) key and item types. Annotate with defaultdict[Key, list[Item]]",
            ));
        }
        if receiver.is_none()
            && binding == Some(Binding::Intrinsic(Intrinsic::DefaultDict))
            && let Some(arguments) = call.arguments().args().split_first()
            && !self.local_collection_root(call.func())
            && let Some(raised) = self.defaultdict_factory_error(call, arguments, Type::None)?
        {
            return Ok(raised);
        }
        if let ast::ExprKind::Attribute(method) = call.func().classify()
            && method.attr().as_str() == "fromhex"
            && (self.unshadowed_builtin(method.value(), "bytes")
                || self.unshadowed_builtin(method.value(), "bytearray"))
        {
            return Err(self.unsupported_builtin("fromhex", &call));
        }
        if let ast::ExprKind::Attribute(method) = call.func().classify()
            && matches!(method.attr().as_str(), "fromhex" | "hex")
            && self.unshadowed_builtin(method.value(), "float")
        {
            return Err(self.unsupported_builtin(&format!("float.{}", method.attr()), &call));
        }
        if receiver.is_none()
            && let ast::ExprKind::Attribute(method) = call.func().classify()
            && let Some(name) = self.unsupported_set_method(method, None)
        {
            return Err(self.unsupported_builtin(name, &call));
        }
        if receiver.is_none()
            && let Some(result) = self.fromkeys_call(call, None)?
        {
            return Ok(result);
        }
        if receiver.is_none()
            && self.unshadowed_builtin(call.func(), "len")
            && call.arguments().keywords().is_empty()
            && let Some([arg]) = call.arguments().args().as_array()
            && self.resolve(arg) == Some(Binding::Intrinsic(Intrinsic::OverloadRegistry))
        {
            return Ok(Expr {
                ty: Type::Int,
                kind: ExprKind::Builtin(Builtin::Typing(ir::TypingOperation::RegistryLen), vec![]),
            });
        }
        if let Some(tuple) = self.fixed_tuple.filter(|proof| proof.at == call.range()) {
            return Ok(self.materialize_fixed_tuple(tuple));
        }
        if let Some(value) = self.cache_constructor(call, binding)? {
            return Ok(value);
        }
        if let Some(value) = self.cache_control(call, receiver.as_ref())? {
            return Ok(value);
        }
        if let Some(Binding::Intrinsic(Intrinsic::MarkMockCallList)) = binding {
            self.reject_builtin_keywords(call)?;
            let Some([values]) = call.arguments().args().as_array() else {
                return Err(error(self.source, &call, "expected a mock call list"));
            };
            let values = self.expr(values)?;
            if !matches!(self.types.element(values.ty), Some(Type::Class(c)) if self.bundled_mock_class(c, "_Call"))
            {
                return Err(error(self.source, &call, "expected a mock call list"));
            }
            return Ok(Expr {
                ty: Type::Bool,
                kind: ExprKind::Builtin(Builtin::MarkMockCallList, vec![values]),
            });
        }
        if let Some(suite) = self.doctest_suite(call, binding)? {
            return Ok(suite);
        }
        if let Some(value) = self.tensor_call(call, binding)? {
            return Ok(value);
        }
        if let Some(value) = self.sys_call(call, binding)? {
            return Ok(value);
        }
        if call
            .arguments()
            .keywords()
            .iter()
            .any(|kw| kw.arg().is_none())
        {
            let keep = |kw: &ast::Keyword<'_>| {
                if kw.arg().is_some() {
                    return true;
                }
                match kw.value().classify() {
                    ast::ExprKind::Dict(d) if d.items().is_empty() => false,
                    ast::ExprKind::Name(n)
                        if self.graph.empty_keywords.contains(self.module, &n)
                            && self
                                .names
                                .get(n.id())
                                .is_some_and(|slot| self.assigned.contains(slot)) =>
                    {
                        false
                    }
                    _ => true,
                }
            };
            if call.arguments().keywords().iter().any(|kw| !keep(&kw)) {
                let normalized = crate::syntax::rebind_call(
                    call,
                    call.func(),
                    call.arguments().args(),
                    call.arguments().keywords().iter().filter(keep),
                );
                return self.call_on(normalized.root(), receiver);
            }
        }
        if self.unshadowed_builtin(call.func(), "dict") {
            return self.dict_constructor(call, None);
        }
        if call
            .arguments()
            .keywords()
            .iter()
            .any(|kw| kw.arg().is_none())
            && !call
                .arguments()
                .args()
                .iter()
                .any(ast::Expr::is_starred_expr)
        {
            // An import exception binds each display before initializing its fields.
            if let Some(kind) = self.exception_category_with_binding(call.func(), || binding)
                && self.is_import_error(kind)
                && self
                    .class_reference_with_binding(call.func(), || binding)
                    .is_none()
            {
                return self.import_error(call, kind, None);
            }
            if let ast::ExprKind::Attribute(method) = call.func().classify()
                && method.attr().as_str() == "__init__"
                && crate::classes::super_method(call).is_none()
                && self.class_reference(method.value()).is_none()
                && self.exception_category(method.value()).is_none()
                && binding.is_none()
            {
                let target = match receiver.take() {
                    Some(value) => value,
                    None => self.expr(method.value())?,
                };
                if target.ty == Type::ImportException {
                    return self.import_error(call, 41, Some(target));
                }
                receiver = Some(target);
            }
        }
        // A saved class constructor has the initializer's declaration.
        // Keep a live keyword mapping for the ordinary source binder.
        if binding.is_none()
            && calls::unpacked_keywords(call)
            && !calls::starred(call)
            && let Some(name) = call.func().as_name_expr()
            && let Some(&slot) = self.names.get(name.id())
            && let ty = self
                .narrowed
                .get(&slot)
                .copied()
                .unwrap_or(self.locals[slot])
            && self.types.constructor_base(ty).is_some()
        {
            let target = self.expr(call.func())?;
            return self.invoke(call, target);
        }
        // A saved positional ABI has no unpacking binder. Check the original
        // displays before keyword lowering replaces them with synthetic names.
        if binding.is_none()
            && calls::has_unpacking(call)
            && let Some(name) = call.func().as_name_expr()
            && let Some(&slot) = self.names.get(name.id())
            && matches!(self.locals[slot], Type::Callable(_))
            && (calls::starred(call) || self.saved_method(self.locals[slot]).is_none())
            && self
                .graph
                .session
                .operand_types(self.module)
                .binds_saved_spread(call)
        {
            return Err(self.unsupported_builtin("saved callable argument unpacking", &call));
        }
        if let Some(expanded) = self.expand_closed_call(call) {
            return self.call_on(expanded.node(), receiver);
        }
        if processes::unsupported_launch_keywords(call)
            && matches!(
                binding,
                Some(Binding::Intrinsic(
                    Intrinsic::Popen
                        | Intrinsic::SubprocessCall
                        | Intrinsic::SubprocessCheckCall
                        | Intrinsic::SubprocessRun
                        | Intrinsic::CheckOutput
                ))
            )
        {
            return Err(self.unsupported_builtin("subprocess launch keywords", &call));
        }
        if binding == Some(Binding::Intrinsic(Intrinsic::OrderedDict)) {
            return self.ordered_dict_constructor(call, None);
        }
        if let Some(Binding::Intrinsic(
            kind @ (Intrinsic::TomliLoads
            | Intrinsic::TomliLoad
            | Intrinsic::TomlDumps
            | Intrinsic::TomliDump),
        )) = binding
        {
            return self.document_call(kind, call);
        }
        if let Some(expression) = self.parse_args(call)? {
            return Ok(expression);
        }
        self.call_with_key_view(call, binding, None, receiver)
    }

    /// A nullable concrete dictionary retains the ordinary key and value
    /// layouts. Default factories, subclasses and heterogeneous fields need
    /// their own lookup semantics and cannot use this path.
    fn optional_plain_dict(&self, ty: Type) -> Option<(Type, Type, Type)> {
        let dict = self.types.payload(ty)?;
        let (key, value) = self.types.plain_dict(dict)?;
        matches!(key, Type::Str | Type::Int | Type::Bytes | Type::Bool)
            .then_some((dict, key, value))
    }

    /// Check the captured value at the operation, independently of any
    /// earlier source-level narrowing through a mutable field or alias.
    fn require_dict(source: Expr, ty: Type, message: &str) -> Expr {
        debug_assert!(matches!(source.kind, ExprKind::Local(_)));
        let missing = Expr {
            ty: Type::Bool,
            kind: ExprKind::Builtin(Builtin::IsNone, vec![source.clone()]),
        };
        Expr {
            ty,
            kind: ExprKind::Conditional(
                Box::new(missing),
                Box::new(calls::type_error(ty, Vec::new(), message.into())),
                Box::new(Expr {
                    ty,
                    kind: ExprKind::Unwrap(Box::new(source)),
                }),
            ),
        }
    }

    fn dict_subscript(
        &mut self,
        mapping: Expr,
        index: ast::Expr<'_>,
        key: Type,
        value: Type,
    ) -> Result<Expr, String> {
        if let Some(fields) = self.types.dictionary_fields(mapping.ty) {
            let field = self.checked_dictionary_field(&fields, index)?;
            let key = self.expr_expected(index, Type::Str)?;
            let item = Expr {
                ty: fields.storage,
                kind: ExprKind::Builtin(Builtin::DictGet, vec![mapping, key]),
            };
            return Ok(if field == fields.storage {
                item
            } else {
                Expr {
                    ty: field,
                    kind: ExprKind::Builtin(Builtin::UnionProject, vec![item]),
                }
            });
        }
        // Reading an ordinary enum-keyed dictionary may probe with an equal integer.
        // A default factory can insert the supplied key, which changes its stored type.
        let integer = (matches!(key, Type::IntEnum(_))
            && !self.types.is_default_sequence_dict(mapping.ty)
            && !self.types.is_counter(mapping.ty))
        .then_some(Type::Int);
        let key = self.expr_expected_or(index, key, integer)?;
        let required = self.required_group_key(&mapping, &key);
        let expression = self
            .projected_group(&mapping, &key)
            .unwrap_or_else(|| Expr {
                ty: value,
                kind: ExprKind::Builtin(Builtin::DictGet, vec![mapping, key]),
            });
        Ok(if required {
            Expr {
                ty: Type::Str,
                kind: ExprKind::Unwrap(Box::new(expression)),
            }
        } else {
            expression
        })
    }

    fn dict_popitem(
        &self,
        call: ast::ExprCall<'_>,
        receiver: Expr,
        args: ast::NodeList<'_, ast::kind::Expr>,
    ) -> Result<Expr, String> {
        if !args.is_empty() || !call.arguments().keywords().is_empty() {
            return Err(error(
                self.source,
                &call,
                "dict.popitem() takes no arguments",
            ));
        }
        let Some((key, value)) = self
            .types
            .mapping(receiver.ty)
            .filter(|&(k, v)| receiver.ty == self.types.dict(k, v))
        else {
            return Err(error(
                self.source,
                &call,
                "dict.popitem requires a plain dictionary",
            ));
        };
        Ok(Expr {
            ty: self.types.tuple(vec![key, value]),
            kind: ExprKind::Builtin(Builtin::DictPopItem, vec![receiver]),
        })
    }

    /// Evaluate the receiver, key and default before the mapping probes its table.
    fn dict_setdefault(
        &mut self,
        call: ast::ExprCall<'_>,
        receiver: Expr,
        args: ast::NodeList<'_, ast::kind::Expr>,
    ) -> Result<Expr, String> {
        self.reject_builtin_keywords(call)?;
        if self.types.dictionary_fields(receiver.ty).is_some() {
            return Err(error(
                self.source,
                &call,
                "TypedDict.setdefault requires a checked field default",
            ));
        }
        let Some((key_type, value_type)) = self.types.mapping(receiver.ty) else {
            return Err(error(
                self.source,
                &call,
                "dict.setdefault requires a dictionary",
            ));
        };
        let Some(([key], rest)) = args.split_first_chunk() else {
            return Err(error(self.source, &call, "dict.setdefault requires a key"));
        };
        let declaration = self.value_declaration(&receiver);
        let owner = self.inferred_storage(&receiver);
        let key = match &owner {
            Some(owner) => self.inserted_operand(owner, true, key, key_type)?,
            None => self.expr_expected_from(key, key_type, declaration)?,
        };
        let value = match (rest, &owner) {
            (items0, Some(owner)) if let Some([default]) = items0.as_array() => {
                self.inserted_operand(owner, false, default, value_type)?
            }
            (items0, None) if let Some([default]) = items0.as_array() => {
                self.expr_expected_from(default, value_type, declaration)?
            }
            (items0, _) if let Some([]) = items0.as_array() => self
                .container_store(owner.as_deref(), false, Expr::none(), value_type, &call)
                .map_err(|e| e.expected_from(declaration, call.range()))?,
            _ => {
                return Err(error(
                    self.source,
                    &call,
                    "dict.setdefault takes at most two arguments",
                ));
            }
        };
        if let Some(expected) = self.graph.keyword_bounds.checked_default(self.module, call) {
            let actual = match &value.kind {
                ExprKind::Builtin(Builtin::BoxValue, args) => args[0].ty,
                _ => value.ty,
            };
            if actual != expected {
                return Err(error(
                    self.source,
                    &call,
                    "keyword default does not match the checked storage type",
                ));
            }
        }
        Ok(Expr {
            ty: value_type,
            kind: ExprKind::Builtin(Builtin::DictSetDefault, vec![receiver, key, value]),
        })
    }

    /// A direct `dict.keys()` operand roots the mapping until the operation.
    /// Other methods called `keys` still use ordinary class/module dispatch.
    fn union_operand(&mut self, source: ast::Expr<'_>) -> Result<(Expr, Option<Type>), String> {
        let mut view = false;
        let value = match source.classify() {
            ast::ExprKind::Call(call) if matches!(call.func().classify(), ast::ExprKind::Attribute(attr) if attr.attr().as_str() == "keys") => {
                self.call_with_key_view(call, self.resolve(call.func()), Some(&mut view), None)?
            }
            _ => self.expr(source)?,
        };
        let key = if view {
            self.types.mapping(value.ty).map(|(key, _)| key)
        } else {
            self.types.set_element(value.ty)
        };
        Ok((value, key))
    }

    fn call_with_key_view(
        &mut self,
        call: ast::ExprCall<'_>,
        binding: Option<Binding>,
        key_view: Option<&mut bool>,
        receiver: Option<Expr>,
    ) -> Result<Expr, String> {
        // Recognizers inspect syntax only. Preserve the order and number of
        // semantic lookups and receiver evaluations below.
        let callee = call.func();
        let member_call = callee.as_attribute_expr().map(|m| (m, m.attr().as_str()));
        let tuple_binding = if self.is_class_receiver(callee) {
            self.class
                .map(|id| Binding::Definition(self.classes.declarations.definitions[id].definition))
        } else {
            binding
        };
        if receiver.is_none()
            && let ast::ExprKind::Attribute(attr) = callee.classify()
            && attr.attr().as_str() == "_make"
            && let Some((origin @ crate::types::TupleOrigin::Declaration(_), declaration)) =
                self.namedtuple_factory(self.resolve(attr.value()))
        {
            return self.namedtuple_make(origin, &declaration, call);
        }
        if let Some((origin, declaration)) = self.namedtuple_factory(tuple_binding) {
            return self.namedtuple_call(origin, &declaration, call);
        }
        if binding == Some(Binding::Intrinsic(Intrinsic::NamedTuple))
            && !self.local_collection_root(callee)
        {
            return Err(self.unsupported_builtin("collections.namedtuple", &call));
        }
        if let Some((method, name)) = crate::classes::super_method(call)
            && self.unshadowed_builtin(name, "super")
        {
            if self.graph.session.class_cell(self.module, &name).is_none() {
                return Err(error(
                    self.source,
                    &name,
                    "super() requires the defining method's __class__ cell and first argument",
                ));
            }
            if method.attr().as_str() == "__init__" {
                return self.call_super_initializer(call);
            }
            if let Some(owner) = self.super_method_owner
                && self.class_receiver.is_some()
            {
                return self.class_super(call, method, owner);
            }
            if let Some(owner) = self.super_method_owner
                && !method.attr().as_str().starts_with("__")
            {
                return self.instance_super(call, method, owner);
            }
            if let Some(owner) = self.super_method_owner
                && let Some(storage) = self.classes.declarations.definitions[owner].storage_base
            {
                let first = self.classes.declarations.definitions[owner].bases[0];
                let base = if self.classes.methods[first].contains_key(method.attr().as_str()) {
                    first
                } else {
                    storage
                };
                return self.call_super_method(call, method, base);
            }
        }
        if let Some(expr) = self.call_direct_base_initializer(call)? {
            return Ok(expr);
        }
        if let Some(expr) = self.explicit_exception_initializer(call)? {
            return Ok(expr);
        }
        if let Some((method, "__missing__")) = member_call
            && self.resolve(method.value()) == Some(Binding::Intrinsic(Intrinsic::DefaultDict))
        {
            let Some((owner, rest)) = call.arguments().args().split_first() else {
                return Err(error(
                    self.source,
                    &call,
                    "defaultdict.__missing__ requires a receiver",
                ));
            };
            let receiver = self.expr(owner)?;
            return self.defaultdict_missing(call, receiver, rest);
        }
        if let Some((method, "most_common")) = member_call
            && self.resolve(method.value()) == Some(Binding::Intrinsic(Intrinsic::Counter))
        {
            return self.counter_most_common(call, None);
        }
        if let Some((method, callee_name)) = member_call
            && matches!(callee_name, "subtract" | "update")
            && self.resolve(method.value()) == Some(Binding::Intrinsic(Intrinsic::Counter))
            && !calls::starred(call)
        {
            let op = if callee_name == "subtract" {
                Binary::Subtract
            } else {
                Binary::Add
            };
            return self.counter_unbound_update(call, op, callee_name);
        }
        if let Some((method, "elements")) = member_call
            && self.resolve(method.value()) == Some(Binding::Intrinsic(Intrinsic::Counter))
        {
            return self.counter_elements(call, None);
        }
        if let ast::ExprKind::Attribute(attribute) = callee.classify()
            && self.unsupported_deque_descriptor(attribute)
        {
            return self.unsupported_deque_call(attribute.attr().as_str(), call);
        }
        if let Some((method, "__len__")) = member_call
            && self
                .graph
                .session
                .is_builtin_sequence_class(self.module, method.value())
        {
            return Err(self.unsupported_builtin("sequence length descriptor", &call));
        }
        if let Some((method, "reverse")) = member_call {
            if self.unshadowed_builtin(method.value(), "list") {
                return self.sequence_reverse(stdlib::ReverseSequence::List, None, call);
            }
            if self.resolve(method.value()) == Some(Binding::Intrinsic(Intrinsic::Deque)) {
                return self.sequence_reverse(stdlib::ReverseSequence::Deque, None, call);
            }
        }
        if let Some((method, "intersection")) = member_call
            && self.unshadowed_builtin(method.value(), "set")
        {
            return self.unbound_intersection(call);
        }
        if let Some((method, "popitem")) = member_call
            && self.unshadowed_builtin(method.value(), "dict")
        {
            let Some((owner, rest)) = call.arguments().args().split_first() else {
                return Err(error(
                    self.source,
                    &call,
                    "unbound dict.popitem requires a receiver",
                ));
            };
            let receiver = self.expr(owner)?;
            return self.dict_popitem(call, receiver, rest);
        }
        if let Some((method, callee_name)) = member_call
            && matches!(callee_name, "clear" | "setdefault")
            && (self.unshadowed_builtin(method.value(), "dict")
                || (callee_name == "clear"
                    && (self.unshadowed_builtin(method.value(), "list")
                        || self.unshadowed_builtin(method.value(), "set")))
                || matches!(
                    self.resolve(method.value()),
                    Some(Binding::Intrinsic(
                        Intrinsic::Counter | Intrinsic::DefaultDict | Intrinsic::OrderedDict
                    ))
                ))
        {
            self.reject_builtin_keywords(call)?;
            if callee_name == "setdefault" {
                let Some((owner, args)) = call.arguments().args().split_first() else {
                    return Err(error(
                        self.source,
                        &call,
                        "unbound dict.setdefault requires a dictionary",
                    ));
                };
                let receiver = self.expr(owner)?;
                return self.dict_setdefault(call, receiver, args);
            }
            let Some([owner]) = call.arguments().args().as_array() else {
                return Err(error(
                    self.source,
                    &call,
                    "unbound clear requires one receiver",
                ));
            };
            let receiver = self.expr(owner)?;
            if self.unshadowed_builtin(method.value(), "set") {
                if self.types.set_element(receiver.ty).is_none() {
                    return Err(error(self.source, &owner, "set.clear requires a set"));
                }
                return Ok(Expr {
                    ty: Type::None,
                    kind: ExprKind::Builtin(Builtin::SetClear, vec![receiver]),
                });
            }
            if self.unshadowed_builtin(method.value(), "list") {
                let receiver = self.mutation_receiver(receiver, &owner)?;
                if self.types.element(receiver.ty).is_none() {
                    return Err(error(self.source, &owner, "list.clear requires a list"));
                }
                return Ok(Expr {
                    ty: Type::None,
                    kind: ExprKind::Builtin(Builtin::ListClear, vec![receiver]),
                });
            }
            if self.types.mapping(receiver.ty).is_none() {
                return Err(error(
                    self.source,
                    &owner,
                    "dict.clear requires a dictionary",
                ));
            }
            return Ok(Expr {
                ty: Type::None,
                kind: ExprKind::Builtin(Builtin::DictClear, vec![receiver]),
            });
        }
        if let Some(value) = self.construct_receiver_type(call)? {
            return Ok(value);
        }
        if let Some(copy) = self.dataclass_copy(call)? {
            return Ok(copy);
        }
        match binding {
            Some(Binding::Intrinsic(Intrinsic::Partial)) => return self.partial(call),
            Some(Binding::Intrinsic(Intrinsic::LoggingShutdown)) => {
                return self.logging_shutdown(call);
            }
            Some(Binding::Intrinsic(Intrinsic::FileConfig)) if calls::has_unpacking(call) => {
                return self.logging_file_config(call);
            }
            _ => {}
        }
        if calls::starred(call) {
            match binding {
                Some(Binding::Intrinsic(Intrinsic::Combinatorial(ir::Combinatorial::Product))) => {
                    return self.starred_product(call);
                }
                Some(Binding::Intrinsic(Intrinsic::Named("math.hypot")))
                    if matches!(
                        call.arguments()
                            .args()
                            .as_array()
                            .map(|nodes| nodes.map(|node| node.classify())),
                        Some([ast::ExprKind::Starred(_)])
                    ) =>
                {
                    return self.math_reduction(call, "math.hypot");
                }
                Some(Binding::Intrinsic(Intrinsic::Credential(name))) => {
                    return self.credential_call(call, name);
                }
                Some(Binding::Intrinsic(Intrinsic::Fd(
                    op @ (ir::FdOperation::Pipe2
                    | ir::FdOperation::TcGetPgrp
                    | ir::FdOperation::TcSetPgrp
                    | ir::FdOperation::Read
                    | ir::FdOperation::Write
                    | ir::FdOperation::CopyFileRange),
                ))) => {
                    return self.fd_call(call, op);
                }
                _ => {}
            }
            if let Some(Binding::Definition(definition)) = binding
                && let Some(signature) = self.functions.get(&definition)
            {
                return self.source_call(call, signature, None, 0);
            }
            if let Some((method, callee_name)) = member_call
                && binding.is_none()
            {
                if let Some(class) = self.class_reference(method.value()) {
                    return self.class_method_call(call, method, class, None);
                }
                let object = match receiver {
                    Some(value) => value,
                    None => self.expr(method.value())?,
                };
                if object.ty == Type::Unrepresented {
                    return Err(self.unsupported_call(call));
                }
                if let Type::Class(class)
                | Type::IntEnum(class)
                | Type::StrEnum(class)
                | Type::Enum(class) = object.ty
                    && self.classes.methods[class].contains_key(callee_name)
                {
                    return self.class_method_call(call, method, class, Some(object));
                }
            } else if binding.is_none() {
                let callable = self.expr(callee)?;
                if callable.ty == Type::FunctionValue {
                    return self.forward_packs(call, callable);
                }
                if callable.ty == Type::Unrepresented {
                    return self.invoke(call, callable);
                }
            }
            return Err(error(
                self.source,
                &call,
                "argument unpacking requires a source-defined function or method",
            ));
        }
        match binding {
            Some(Binding::Intrinsic(Intrinsic::CachePath { reverse })) => {
                return self.cache_path_call(call, reverse);
            }
            Some(Binding::Intrinsic(Intrinsic::ModuleSpec)) => return self.module_spec(call),
            Some(Binding::Intrinsic(Intrinsic::SimpleNamespace)) => {
                return self.simple_namespace(call);
            }
            _ => {}
        }
        // A single mapping may supply the complete keyword-rest dictionary
        // of a bound source method. Resolve the receiver once here. Each
        // concrete target still checks its own declaration before binding.
        if calls::unpacked_keywords(call)
            && binding.is_none()
            && let Some((method, callee_name)) = member_call
            && self.class_reference(method.value()).is_none()
        {
            let object = match receiver {
                Some(value) => value,
                None => self.expr(method.value())?,
            };
            if let Type::Class(class) = object.ty
                && let definition = &self.classes.declarations.definitions[class]
                && definition.concrete_methods.contains(callee_name)
                && self.graph.modules[definition.definition.module].is_python_source()
            {
                return self.class_method_call(call, method, class, Some(object));
            }
            return Err(error(self.source, &call, calls::UNSUPPORTED_UNPACKING));
        }
        if calls::unpacked_keywords(call)
            && !self.local_rest_mapping(call)
            && self.mapped_class(call, binding).is_none()
            && !matches!(binding, Some(Binding::Definition(id))
                if self.functions.get(&id).is_some_and(|s| calls::rest_keywords(call, &s.params).1.is_some() || calls::named_mapping(call, &s.params).is_some()))
        {
            return Err(error(self.source, &call, calls::UNSUPPORTED_UNPACKING));
        }
        if self.unshadowed_builtin(callee, "dict")
            && call.arguments().args().is_empty()
            && !call.arguments().keywords().is_empty()
        {
            return self.dict_constructor(call, None);
        }
        if self.unshadowed_builtin(callee, "set")
            && let Some([input]) = call.arguments().args().as_array()
            && call.arguments().keywords().is_empty()
        {
            if pipelines::is_pipeline_expression(self, input)
                || matches!(input.classify(), ast::ExprKind::Call(producer) if self.unshadowed_builtin(producer.func(), "range"))
            {
                let iterable = self.expansion_input(input, None)?;
                let source = self.prepare_iteration(iterable, &input, false)?;
                return self.collect_set(source, &input);
            }
            let (source, key) = self.union_operand(input)?;
            if let Some(element) = self.types.cursor_element(source.ty) {
                let cursor = self.prepare_cursor(source, element);
                return self.collect_set(cursor, &input);
            }
            if let Some(key) = key.or_else(|| {
                let (key, _) = self.types.mapping(source.ty)?;
                Some(key)
            }) {
                return Ok(Expr {
                    ty: self.types.set(key),
                    kind: ExprKind::Builtin(Builtin::KeySet, vec![source]),
                });
            }
            if matches!(
                source.ty,
                Type::ListInt | Type::List(_) | Type::VarTuple(_) | Type::Str | Type::Bytes
            ) || self.types.collection_item(source.ty).is_some()
                || self
                    .types
                    .homogeneous_tuple_element(source.ty)
                    .is_some_and(|ty| self.types.hashable_key(ty))
            {
                return self
                    .prepare_container(source, false, &input, false)
                    .and_then(|items| self.collect_set(items, &input))
                    .map_err(|_| self.unsupported_builtin("set", &call));
            }
            return Err(self.unsupported_builtin("set", &call));
        }
        if let Some(cached) = self.local_cached_value(callee) {
            return self.invoke(call, cached);
        }
        if let Some(binding) = self.local_function_binding(callee) {
            if binding.overload_stub {
                let callable = self.local(
                    binding
                        .value_slot
                        .expect("an overloaded definition has a stub object"),
                );
                return self.invoke(call, callable);
            }
            if let Some(slot) = binding.value_slot
                && self.types.dispatcher(self.locals[slot]).is_some()
            {
                return self.invoke(call, self.local(slot));
            }
            if let Some(definition) = binding.generic.clone() {
                return self.call_generic_awaitable(call, definition.node());
            }
            let function = binding.target(self.source, &callee)?.clone();
            return self.call_local_function(call, &function);
        }
        if let Some((method, "keys")) = member_call
            && let ast::ExprKind::Call(load) = method.value().classify()
            && let Some(Binding::Intrinsic(op @ (Intrinsic::TomllibLoad | Intrinsic::TomllibLoads))) =
                self.resolve(load.func())
        {
            self.reject_builtin_keywords(call)?;
            if !call.arguments().args().is_empty() {
                return Err(error(self.source, &call, "keys() takes no arguments"));
            }
            let text = self.tomllib_input(load, op)?;
            return Ok(Expr {
                ty: Type::StringKeys,
                kind: ExprKind::Builtin(Builtin::TomlKeys, vec![text]),
            });
        }
        if let ast::ExprKind::Subscript(s) = callee.classify()
            && self.resolve(s.value()) == Some(Binding::Intrinsic(Intrinsic::Deque))
        {
            let ty = annotation(
                s.slice(),
                self.graph,
                self.module,
                self.classes.declarations,
                self.types,
            )?;
            return self.deque_new(call, Some(ty));
        }
        if let ast::ExprKind::Subscript(s) = callee.classify()
            && self.resolve(s.value()) == Some(Binding::Intrinsic(Intrinsic::Counter))
        {
            let ty = annotation(
                s.slice(),
                self.graph,
                self.module,
                self.classes.declarations,
                self.types,
            )?;
            return self.counter(call, None, Some(ty));
        }
        match binding {
            Some(Binding::Intrinsic(Intrinsic::ForwardRef)) => return self.forward_ref(call),
            binding if typing::is_dummy(self.graph, binding) => {
                return self.invoke(call, typing::dummy());
            }
            Some(Binding::Intrinsic(
                op @ (Intrinsic::Overload | Intrinsic::GetOverloads | Intrinsic::ClearOverloads),
            )) => return self.typing_overload(call, op),
            Some(Binding::Intrinsic(Intrinsic::GetAnnotations)) => {
                return self.get_annotations(call);
            }
            Some(Binding::Intrinsic(Intrinsic::AnnotationTypeRepr)) => {
                return self.annotation_type_repr(call);
            }
            Some(Binding::Intrinsic(
                kind @ (Intrinsic::RunLoop
                | Intrinsic::NewLoop
                | Intrinsic::SetLoop
                | Intrinsic::EnsureTask
                | Intrinsic::TaskGroup
                | Intrinsic::Semaphore),
            )) => {
                return self.async_builtin(kind, call);
            }
            Some(Binding::Intrinsic(Intrinsic::Declaration("_tokenize.TokenizerIter"))) => {
                return self.tokenizer_iter(call);
            }
            Some(Binding::Intrinsic(Intrinsic::Declaration(symbol))) => {
                return Err(error(
                    self.source,
                    &call,
                    &format!("no native implementation for {symbol}"),
                ));
            }
            Some(Binding::TypeAlias(module, index))
                if matches!(
                    self.graph.modules[module].aliases[index],
                    crate::modules::TypeAlias::NewType(_)
                ) =>
            {
                self.reject_builtin_keywords(call)?;
                let Some([value]) = call.arguments().args().as_array() else {
                    return Err(error(
                        self.source,
                        &call,
                        "NewType constructors take one positional value",
                    ));
                };
                return self.typed_expr(value);
            }
            Some(Binding::Intrinsic(Intrinsic::Placeholder(kind))) => {
                return self.placeholder_call(call, partials::singleton(kind), kind);
            }
            Some(Binding::Intrinsic(Intrinsic::SingleDispatch)) => {
                return self.single_dispatch(call);
            }
            Some(Binding::Intrinsic(Intrinsic::Reduce)) => return self.reduce_call(call),
            Some(Binding::Intrinsic(Intrinsic::UpdateWrapper)) => return self.update_wrapper(call),
            Some(Binding::Intrinsic(Intrinsic::CmpToKey)) => return self.cmp_to_key(call),
            Some(Binding::Intrinsic(Intrinsic::Named("typing._type_check"))) => {
                self.reject_builtin_keywords(call)?;
                // CPython returns a builtin class unchanged. The diagnostic
                // argument still runs even when no type conversion is needed.
                if let Some([arg, message]) = call.arguments().args().as_array()
                    && let Some(name) = arg.as_name_expr()
                    && annotations::is_builtin_type(name.id())
                    && self.unshadowed_builtin(arg, name.id())
                {
                    let message = self.expr(message)?;
                    return Ok(
                        self.evaluated_receiver(Some(message), annotations::class_value(name.id()))
                    );
                }
                return Err(error(
                    self.source,
                    &call,
                    "typing._type_check requires a builtin class and a message",
                ));
            }
            Some(Binding::Intrinsic(Intrinsic::Cast)) => {
                if let Some((target, value)) = typing::cast_arguments(call) {
                    match target.classify() {
                        ast::ExprKind::StringLiteral(literal) => {
                            check_string(literal, self.source)?;
                            return self.typed_expr(value);
                        }
                        // These names have already been evaluated by the module's
                        // static alias collector. Resolve the live binding, never
                        // a TYPE_CHECKING-only name or a shadowed local. The
                        // assertion supplies no type evidence for its operand.
                        ast::ExprKind::Name(_) | ast::ExprKind::Attribute(_)
                            if self.has_static_namespace_root(target)
                                && matches!(self.resolve(target), Some(Binding::TypeAlias(owner, index))
                                if matches!(self.graph.modules[owner].aliases[index],
                                    crate::modules::TypeAlias::Expression(_) | crate::modules::TypeAlias::NewType(_))) =>
                        {
                            return self.typed_expr(value);
                        }
                        _ => {}
                    }
                }
                self.reject_builtin_keywords(call)?;
                if let Some((ast::ExprKind::Subscript(target), value)) = call
                    .arguments()
                    .args()
                    .as_array()
                    .map(|[node0, node1]| (node0.classify(), node1))
                    && annotations::sequence_annotation(self.resolve(target.value()))
                    && let Some(element) = target.slice().as_name_expr()
                    && (matches!(self.resolve(target.slice()), Some(Binding::Definition(id))
                            if self.classes.declarations.ids.contains_key(&id))
                        || (annotations::is_builtin_type(element.id())
                            && self.unshadowed_builtin(target.slice(), element.id())))
                {
                    // Resolving the static class declarations above accounts
                    // for their reads. The asserted type supplies no evidence
                    // about the actual element layout.
                    return self.typed_expr(value);
                }
                if let Some((ast::ExprKind::Subscript(target), value)) = call
                    .arguments()
                    .args()
                    .as_array()
                    .map(|[node0, node1]| (node0.classify(), node1))
                    && self.resolve(target.value())
                        == Some(Binding::Intrinsic(Intrinsic::TYPING_IO))
                    && self.resolve(target.slice()) == Some(Binding::Intrinsic(Intrinsic::Any))
                {
                    // Both names are checked intrinsic declarations. A cast
                    // still returns the original stream or proxy object.
                    return self.typed_expr(value);
                }
                if let Some([target, value]) = call.arguments().args().as_array()
                    && (matches!(
                        self.resolve(target),
                        Some(Binding::Intrinsic(
                            Intrinsic::BytesIo
                                | Intrinsic::StringIo
                                | Intrinsic::BinaryIO
                                | Intrinsic::TextIO
                                | Intrinsic::TYPING_IO
                        ))
                    ) || target.as_name_expr().is_some_and(|name| {
                        annotations::is_builtin_type(name.id())
                            && self.unshadowed_builtin(target, name.id())
                    }))
                {
                    // Python cast() returns its operand, including on a wrong assertion.
                    return self.typed_expr(value);
                }
                return Err(error(
                    self.source,
                    &call,
                    "typing.cast requires a quoted type and a value",
                ));
            }
            Some(Binding::Intrinsic(Intrinsic::WeakKeyDictionary)) => {
                if !call.arguments().is_empty() {
                    return Err(error(
                        self.source,
                        &call,
                        "only empty WeakKeyDictionary() is supported",
                    ));
                }
                return Ok(Expr {
                    ty: self
                        .types
                        .weak_dictionary((self.module, call.start().to_u32())),
                    kind: ExprKind::Builtin(Builtin::WeakDictNew, Vec::new()),
                });
            }
            Some(Binding::Intrinsic(Intrinsic::WeakProxy)) => {
                return self.weak_proxy(call);
            }
            Some(Binding::Intrinsic(Intrinsic::UnicodeProperty(property))) => {
                return self.unicode_character_property(call, property);
            }
            Some(Binding::Intrinsic(Intrinsic::UnicodeNormalize { check })) => {
                return self.unicode_normalize(call, check);
            }
            Some(Binding::Intrinsic(Intrinsic::CodecLookup)) => return self.codec_lookup(call),
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            Some(Binding::Intrinsic(Intrinsic::SocketControlSize { padded })) => {
                let params = [ParameterKind::PositionalOnly.parameter("length", Type::Int, None)];
                let args = self.arguments(call, &params, None)?;
                return Ok(self.ordered_builtin(
                    Builtin::Socket(ir::SocketOp::ControlSize { padded }),
                    Type::Int,
                    args,
                ));
            }
            Some(Binding::Intrinsic(Intrinsic::SocketGetHostByName)) => {
                return self.socket_gethostbyname(call);
            }
            Some(Binding::Intrinsic(Intrinsic::SocketGetAddrInfo)) => {
                return self.socket_getaddrinfo(call);
            }
            Some(Binding::Intrinsic(Intrinsic::SocketCreateConnection)) => {
                return self.socket_create_connection(call);
            }
            Some(Binding::Intrinsic(Intrinsic::SocketGetFqdn)) => {
                let params = [parameter(
                    "name",
                    Type::Str,
                    Some(Expr {
                        ty: Type::Str,
                        kind: ExprKind::Str(String::new()),
                    }),
                )];
                let args = self.arguments(call, &params, None)?;
                return Ok(self.ordered_builtin(
                    Builtin::Socket(ir::SocketOp::GetFqdn),
                    Type::Str,
                    args,
                ));
            }
            Some(Binding::Intrinsic(Intrinsic::Named(
                "sqlite3.connect" | "sqlite3.Connection",
            ))) => {
                let args = self.arguments(call, &[parameter("database", Type::Str, None)], None)?;
                return Ok(self.ordered_builtin(
                    Builtin::SqliteConnect,
                    Type::SqliteConnection,
                    args,
                ));
            }
            Some(Binding::Intrinsic(Intrinsic::Socket)) => return self.socket_constructor(call),
            Some(Binding::Intrinsic(Intrinsic::ThreadClass)) => {
                return self.thread_constructor(call);
            }
            Some(Binding::Intrinsic(Intrinsic::ThreadPoolClass)) => {
                return self.pool_constructor(call);
            }
            Some(Binding::Intrinsic(Intrinsic::ThreadLockClass { reentrant })) => {
                return self.lock_constructor(call, reentrant);
            }
            Some(Binding::Intrinsic(
                intrinsic @ (Intrinsic::ThreadCurrent
                | Intrinsic::ThreadGetIdent
                | Intrinsic::ThreadActiveCount),
            )) => return self.thread_function(call, intrinsic),

            Some(Binding::Intrinsic(Intrinsic::CodecGetWriter)) => {
                return self.codec_getwriter(call);
            }
            Some(Binding::Intrinsic(
                op @ (Intrinsic::Sha1
                | Intrinsic::Sha256
                | Intrinsic::NamedHash(_)
                | Intrinsic::HashNew),
            )) => {
                return self.hash_constructor(call, op);
            }
            Some(Binding::Intrinsic(Intrinsic::HashFileDigest)) => {
                return self.hash_file_digest(call);
            }
            Some(Binding::Intrinsic(Intrinsic::HmacCompareDigest)) => {
                return self.hmac_compare_digest(call);
            }
            Some(Binding::Intrinsic(Intrinsic::NullContext)) => return self.null_context(call),
            Some(Binding::Intrinsic(Intrinsic::StringIo)) => return self.string_io(call),
            Some(Binding::Intrinsic(Intrinsic::Named("io.TextIOWrapper"))) => {
                return self.text_wrapper(call, false);
            }
            Some(Binding::Intrinsic(Intrinsic::ContextVar)) => {
                return self.context_constructor(call, None);
            }
            Some(Binding::Intrinsic(kind @ (Intrinsic::Context | Intrinsic::CopyContext))) => {
                if !call.arguments().args().is_empty() || !call.arguments().keywords().is_empty() {
                    return Err(error(
                        self.source,
                        &call,
                        "Context() and copy_context() take no arguments",
                    ));
                }
                return Ok(contextvars::op(
                    if kind == Intrinsic::Context {
                        ir::ContextOperation::New
                    } else {
                        ir::ContextOperation::CopyCurrent
                    },
                    Type::Context,
                    vec![],
                ));
            }
            Some(Binding::Intrinsic(Intrinsic::BytesIo)) => {
                let args = self.arguments(
                    call,
                    &[parameter(
                        "initial_bytes",
                        Type::Bytes,
                        Some(Expr {
                            ty: Type::Bytes,
                            kind: ExprKind::Bytes(Vec::new()),
                        }),
                    )],
                    None,
                )?;
                return Ok(self.ordered_builtin(Builtin::BytesIo, Type::BytesIO, args));
            }
            Some(Binding::Intrinsic(Intrinsic::ZipFile)) => return self.zipfile_constructor(call),
            Some(Binding::Intrinsic(Intrinsic::ZipImportIndex)) => {
                let args = self.arguments(call, &[parameter("path", Type::Str, None)], None)?;
                return Ok(self.ordered_builtin(Builtin::ZipImportIndex, Type::ZipFile, args));
            }
            Some(Binding::Intrinsic(Intrinsic::ARRAY)) => return self.float_array(call),
            Some(Binding::Intrinsic(Intrinsic::Deque)) => return self.deque_new(call, None),
            Some(Binding::Intrinsic(Intrinsic::Counter)) => return self.counter(call, None, None),
            Some(Binding::Intrinsic(Intrinsic::ChainMap)) => return self.chainmap(call, None),
            Some(Binding::Intrinsic(Intrinsic::CountElements)) => return self.count_elements(call),
            Some(Binding::Intrinsic(Intrinsic::TracebackFormatter(name))) => {
                return Err(self.unsupported_builtin(name, &call));
            }
            Some(Binding::Intrinsic(
                Intrinsic::StandardEnum | Intrinsic::IntEnum | Intrinsic::StrEnum,
            )) if call.arguments().args().len() >= 2
                || call
                    .arguments()
                    .keywords()
                    .iter()
                    .any(|kw| kw.arg().as_deref() == Some("names")) =>
            {
                return Err(self.unsupported_builtin("enum.Enum", &call));
            }
            Some(Binding::Intrinsic(Intrinsic::BuiltinsHex)) => {
                return self.hex_call(call);
            }
            Some(Binding::Intrinsic(Intrinsic::TotalOrdering)) => {
                return Err(self.unsupported_builtin(
                    "functools.total_ordering outside a class decorator",
                    &call,
                ));
            }
            Some(Binding::Intrinsic(Intrinsic::CachedProperty)) => {
                return Err(self.unsupported_builtin("functools.cached_property", &call));
            }
            Some(Binding::Intrinsic(Intrinsic::Named("pkgutil.get_data"))) => {
                return Err(self.unsupported_builtin("pkgutil.get_data", &call));
            }
            Some(Binding::Intrinsic(Intrinsic::PlatformText(symbol))) => {
                self.arguments(call, &[], None)?;
                return Ok(platform::text(symbol));
            }
            Some(Binding::Intrinsic(Intrinsic::PlatformLibcVer)) => {
                self.arguments(call, &[], None)?;
                return Ok(platform::libc_ver(self.types));
            }
            Some(Binding::Intrinsic(Intrinsic::PlatformMacVer)) => {
                self.arguments(call, &[], None)?;
                return Ok(platform::mac_ver(self.types));
            }
            Some(Binding::Intrinsic(Intrinsic::Named(
                name @ ("bisect.bisect_left" | "bisect.bisect_right"),
            ))) => {
                let bounded = call.arguments().args().len() > 2
                    || call.arguments().keywords().iter().any(|keyword| {
                        keyword
                            .arg()
                            .as_ref()
                            .is_some_and(|name| matches!(name.as_str(), "lo" | "hi"))
                    });
                let key_none = call.arguments().keywords().iter().any(|keyword| {
                    keyword
                        .arg()
                        .as_ref()
                        .is_some_and(|name| name.as_str() == "key")
                        && matches!(keyword.value().classify(), ast::ExprKind::NoneLiteral(_))
                });
                let mut params = vec![
                    parameter("a", Type::ListInt, None),
                    parameter("x", Type::Int, None),
                ];
                if bounded {
                    params.push(parameter("lo", Type::Int, Some(Expr::integer(0))));
                    params.push(parameter("hi", Type::Int, Some(Expr::integer(-1))));
                }
                if key_none {
                    params.push(ParameterKind::KeywordOnly.parameter("key", Type::None, None));
                }
                let mut tuple = false;
                let mut args = self
                    .arguments_with(call, &params, None, |checker, index, source| {
                        if index == 3 && matches!(source.classify(), ast::ExprKind::NoneLiteral(_))
                        {
                            return Ok(Expr::integer(-1));
                        }
                        if key_none && index == params.len() - 1 {
                            return if matches!(source.classify(), ast::ExprKind::NoneLiteral(_)) {
                                Ok(Expr::none())
                            } else {
                                Err(checker.unsupported_builtin(name, &source))
                            };
                        }
                        let value = checker.expr(source)?;
                        if index == 0 {
                            if value.ty == Type::ListInt {
                                tuple = false;
                            } else if checker.types.var_tuple_element(value.ty) == Some(Type::Int) {
                                tuple = true;
                            } else {
                                return Err(checker.unsupported_builtin(name, &source));
                            }
                        } else if value.ty != params[index].ty {
                            return Err(checker.unsupported_builtin(name, &source));
                        }
                        Ok(value)
                    })
                    .map_err(|_| self.unsupported_builtin(name, &call))?;
                if key_none {
                    let immediate = args.order.pop().unwrap();
                    args.values.remove(immediate);
                    for index in &mut args.order {
                        *index -= usize::from(*index > immediate);
                    }
                }
                let left = name.ends_with("_left");
                let builtin = if bounded {
                    Builtin::BisectIntSequenceBounds { left, tuple }
                } else {
                    Builtin::BisectIntSequence { left, tuple }
                };
                return Ok(self.ordered_builtin(builtin, Type::Int, args));
            }
            Some(Binding::Intrinsic(Intrinsic::Named(
                name @ ("imre._calendar.month_grid"
                | "calendar.monthcalendar"
                | "calendar.firstweekday"
                | "calendar.setfirstweekday"),
            ))) => return self.month_grid_call(name, call),
            Some(Binding::Intrinsic(Intrinsic::Named(
                name @ ("base64.b32encode"
                | "base64.b32hexencode"
                | "base64.b32decode"
                | "base64.b32hexdecode"),
            ))) => return self.base32_codec(call, name),
            Some(Binding::Intrinsic(Intrinsic::Named(
                name @ ("base64.a85encode" | "base64.b85encode" | "base64.z85encode"),
            ))) => return self.base85_encode(call, name),
            Some(Binding::Intrinsic(Intrinsic::Named(
                name @ ("operator.is_" | "operator.is_not"),
            ))) => {
                if let Some((left, op, right)) = self.operator_identity_call(call, name) {
                    return self.identity_comparison(left, right, op, &call);
                }
                return Err(error(
                    self.source,
                    &call,
                    "checked operator identity functions require two positional arguments",
                ));
            }
            Some(Binding::Intrinsic(Intrinsic::OperatorCall)) => {
                let args = &call.arguments();
                if let Some(target) = args.args().first()
                    && !args.args().iter().any(ast::Expr::is_starred_expr)
                    && args.keywords().iter().all(|kw| kw.arg().is_some())
                    && self.graph.session.is_stdlib_function(
                        self.module,
                        callee,
                        "_operator",
                        "call",
                    )
                {
                    let rewrite = crate::syntax::rebind_call(
                        call,
                        target,
                        args.args().slice(1..),
                        args.keywords(),
                    );
                    let forwarded = rewrite.root();
                    // Preserve the ordinary checked binder for an exact named function.
                    if target
                        .as_name_expr()
                        .is_some_and(|name| !self.names.contains_key(name.id()))
                        && matches!(self.resolve(target), Some(Binding::Definition(id)) if self.functions.contains_key(&id))
                    {
                        return self.call(forwarded);
                    }
                    let value = self.expr(target)?;
                    return self.invoke(forwarded, value);
                }
                return Err(error(
                    self.source,
                    &call,
                    "checked operator.call requires a resolved target and explicit arguments",
                ));
            }
            Some(Binding::Intrinsic(Intrinsic::OperatorNot)) => {
                if let Some([arg]) = call.arguments().args().as_array()
                    && call.arguments().keywords().is_empty()
                    && self.graph.session.is_stdlib_function(
                        self.module,
                        callee,
                        "_operator",
                        "not_",
                    )
                {
                    // A function argument is evaluated as a value before its truth is tested.
                    let value = self.expr(arg)?;
                    let truth = self.test_truth(value, &arg)?;
                    return Ok(Expr::not(truth));
                }
                return Err(error(
                    self.source,
                    &call,
                    "checked operator.not_ requires a resolved call with one positional argument",
                ));
            }
            Some(Binding::Intrinsic(Intrinsic::MathPerm)) => return self.math_perm(call),
            Some(Binding::Intrinsic(Intrinsic::Named(name @ ("math.comb" | "math.factorial"))))
                if call.arguments().keywords().is_empty() =>
            {
                let (member, op) = match (name, call.arguments().args().len()) {
                    ("math.comb", 2) => ("comb", Builtin::MathComb),
                    ("math.factorial", 1) => ("factorial", Builtin::MathFactorial),
                    _ => return Err(self.unsupported_builtin(name, &call)),
                };
                if self
                    .graph
                    .session
                    .is_stdlib_function(self.module, callee, "math", member)
                {
                    let args = call
                        .arguments()
                        .args()
                        .iter()
                        .map(|arg| self.expr(arg).map(powers::integer))
                        .collect::<StdResult<Vec<_>, _>>()?;
                    if args.iter().all(|arg| arg.ty == Type::Int) {
                        return Ok(Expr {
                            ty: Type::Int,
                            kind: ExprKind::Builtin(op, args),
                        });
                    }
                }
                return Err(self.unsupported_builtin(name, &call));
            }
            Some(Binding::Intrinsic(Intrinsic::Statistic(op))) => return self.statistic(call, op),
            Some(Binding::Intrinsic(Intrinsic::Named("math.sumprod"))) => {
                return self.sumprod_call(call);
            }
            Some(Binding::Intrinsic(Intrinsic::Named(
                name @ ("math.fsum" | "math.hypot" | "math.dist"),
            ))) => {
                return self.math_reduction(call, name);
            }
            Some(Binding::Intrinsic(Intrinsic::Named(name @ "math.prod"))) => {
                return self
                    .math_product(call)
                    .map_err(|_| self.unsupported_builtin(name, &call));
            }
            Some(Binding::Intrinsic(Intrinsic::Named("_signal.pause"))) => {
                if call.arguments().is_empty() {
                    return Ok(Expr {
                        ty: Type::None,
                        kind: ExprKind::Builtin(Builtin::SignalPause, vec![]),
                    });
                }
                calls::reject_unpacking(call, self.source)?;
                let message = if call.arguments().keywords().is_empty() {
                    format!(
                        "_signal.pause() takes no arguments ({} given)",
                        call.arguments().args().len()
                    )
                } else {
                    "_signal.pause() takes no keyword arguments".to_owned()
                };
                return self.positional_argument_error(
                    call,
                    &[],
                    Type::None,
                    unpacking::string(message),
                );
            }
            Some(Binding::Intrinsic(Intrinsic::Named(
                name @ ("gzip.compress" | "gzip.decompress"),
            ))) => {
                let Some([input]) = call.arguments().args().as_array() else {
                    return Err(self.unsupported_builtin(name, &call));
                };
                let data = self.expr(input)?;
                if data.ty != Type::Bytes || !call.arguments().keywords().is_empty() {
                    return Err(error(
                        self.source,
                        &call,
                        "native gzip compression and decompression require bytes and default options",
                    ));
                }
                let compress = name == "gzip.compress";
                return Ok(Expr {
                    ty: Type::Bytes,
                    kind: ExprKind::Builtin(Builtin::GzipBytes { compress }, vec![data]),
                });
            }
            Some(Binding::Intrinsic(Intrinsic::BinaryStruct(operation))) => {
                if let ast::ExprKind::Attribute(attr) = callee.classify()
                    && self
                        .graph
                        .session
                        .is_stdlib_module(self.module, attr.value(), "struct")
                {
                    self.graph
                        .checked_builtin_attribute(self.module, attr.range());
                }
                return self.binary_struct_call(call, operation, None);
            }
            Some(Binding::Intrinsic(Intrinsic::Named("struct._clearcache"))) => {
                if let ast::ExprKind::Attribute(attr) = callee.classify()
                    && self
                        .graph
                        .session
                        .is_stdlib_module(self.module, attr.value(), "struct")
                {
                    self.graph
                        .checked_builtin_attribute(self.module, attr.range());
                }
                if call.arguments().is_empty() {
                    // Checked struct operations have no shared format cache.
                    return Ok(Expr::none());
                }
                calls::reject_unpacking(call, self.source)?;
                let message = if call.arguments().keywords().is_empty() {
                    format!(
                        "_struct._clearcache() takes no arguments ({} given)",
                        call.arguments().args().len()
                    )
                } else {
                    "_struct._clearcache() takes no keyword arguments".to_owned()
                };
                let values = call
                    .arguments()
                    .args()
                    .iter()
                    .chain(
                        call.arguments()
                            .keywords()
                            .iter()
                            .map(|keyword| keyword.value()),
                    )
                    .map(|value| self.expr(value))
                    .collect::<StdResult<_, _>>()?;
                return Ok(calls::type_error(Type::None, values, message));
            }
            Some(Binding::Intrinsic(Intrinsic::Named("posix.system"))) => {
                let args = self.arguments_with(
                    call,
                    &[calls::parameter("command", Type::Str, None)],
                    None,
                    |checker, _, arg| checker.fspath_argument(arg),
                )?;
                return Ok(self.ordered_builtin(
                    Builtin::process(ir::ProcessOperation::System),
                    Type::Int,
                    args,
                ));
            }
            Some(Binding::Intrinsic(Intrinsic::Named("posix.getpid")))
                if call.arguments().is_empty()
                    && self.graph.session.is_stdlib_function(
                        self.module,
                        callee,
                        "os",
                        "getpid",
                    ) =>
            {
                return Ok(Expr {
                    ty: Type::Int,
                    kind: ExprKind::Builtin(Builtin::process(ir::ProcessOperation::GetPid), vec![]),
                });
            }
            Some(Binding::Intrinsic(Intrinsic::Named("itertools.accumulate")))
                if self.is_accumulate(call, binding) =>
            {
                let args = self.accumulate_args(call)?;
                if args.function.ty != Type::None
                    || !matches!(
                        args.source.ty,
                        Type::ListInt | Type::List(_) | Type::Tuple(_) | Type::VarTuple(_)
                    )
                {
                    return Err(self.unsupported_builtin("itertools.accumulate", &call));
                }
                let mut operands = vec![args.source];
                operands.extend(args.initial);
                return Ok(args.scope.finish(Expr {
                    ty: self.types.cursor(args.element),
                    kind: ExprKind::Builtin(Builtin::AccumulateCursor, operands),
                }));
            }
            Some(Binding::Intrinsic(Intrinsic::Named("contextlib.redirect_stdout"))) => {
                let Some([arg]) = call.arguments().args().as_array() else {
                    return Err(self.unsupported_builtin("contextlib.redirect_stdout", &call));
                };
                let target = self.expr(arg)?;
                if !call.arguments().keywords().is_empty()
                    || !matches!(target.ty, Type::TextIO | Type::TextWrapper | Type::StringIO)
                {
                    return Err(self.unsupported_builtin("contextlib.redirect_stdout", &call));
                }
                // Distinct managers own distinct records even for the same target.
                let ty = Type::RedirectStdout {
                    string_io: target.ty == Type::StringIO,
                };
                let record = Expr {
                    ty: self.types.tuple(vec![target.ty]),
                    kind: ExprKind::Tuple(vec![target]),
                };
                return Ok(Expr {
                    ty,
                    kind: ExprKind::Builtin(Builtin::RecordView, vec![record]),
                });
            }
            Some(Binding::Intrinsic(Intrinsic::Named("posix.mkdir"))) => {
                return self.make_directory(call, false);
            }
            Some(Binding::Intrinsic(Intrinsic::Named(
                name @ ("gettext.gettext"
                | "gettext.ngettext"
                | "gettext.textdomain"
                | "gettext.bindtextdomain"),
            ))) => {
                return self.gettext_call(name, call);
            }
            Some(Binding::Intrinsic(Intrinsic::Named("difflib.get_close_matches"))) => {
                const NAME: &str = "difflib.get_close_matches";
                let Some([query, candidates]) = call.arguments().args().as_array() else {
                    return Err(self.unsupported_builtin(NAME, &call));
                };
                if !call.arguments().keywords().is_empty() {
                    return Err(self.unsupported_builtin(NAME, &call));
                }
                let word = self.expr(query)?;
                if !matches!(word.ty, Type::Str | Type::StrLiteral(_)) {
                    return Err(self.unsupported_builtin(NAME, &call));
                }
                let ty = self.types.list(Type::Str);
                let items = if candidates.is_list_expr() {
                    self.expr_expected(candidates, ty)?
                } else {
                    self.expr(candidates)?
                };
                let items = if self.types.element(items.ty) == Some(Type::Str) {
                    items
                } else if self.types.cursor_element(items.ty) == Some(Type::Str) {
                    let input = self.iteration_value(items, false, &candidates)?;
                    self.collect_list(input, false, Some(Type::Str), &call)?
                } else if items.ty == Type::StringIterable {
                    Expr {
                        ty,
                        kind: ExprKind::Builtin(Builtin::StringIterationList, vec![items]),
                    }
                } else {
                    return Err(self.unsupported_builtin(NAME, &call));
                };
                return Ok(Expr {
                    ty,
                    kind: ExprKind::Builtin(Builtin::GetCloseMatches, vec![word, items]),
                });
            }
            Some(Binding::Intrinsic(Intrinsic::Named("getpass.getpass"))) => {
                return self.getpass(call);
            }
            Some(Binding::Intrinsic(Intrinsic::Named("glob.glob"))) => {
                return self.glob_names(call);
            }
            Some(Binding::Intrinsic(Intrinsic::Named("os.listdir"))) => {
                return self.os_listdir(call);
            }
            Some(Binding::Intrinsic(Intrinsic::Named("contextlib.ExitStack"))) => {
                if !call.arguments().is_empty() {
                    return Err(self.unsupported_builtin("contextlib.ExitStack arguments", &call));
                }
                return Ok(contexts::op(
                    ir::ProcessOperation::ExitStackNew,
                    Type::ExitStack,
                    vec![],
                ));
            }
            Some(Binding::Intrinsic(Intrinsic::Named(
                name @ ("pwd.getpwuid" | "pwd.getpwnam"),
            ))) => {
                let by_name = name == "pwd.getpwnam";
                let (param, ty) = if by_name {
                    ("name", Type::Str)
                } else {
                    ("uidobj", Type::Int)
                };
                let params = [ParameterKind::PositionalOnly.parameter(param, ty, None)];
                let args = self.arguments(call, &params, None)?;
                let entry = self.types.struct_sequence(
                    "pwd.struct_passwd",
                    &[
                        "pw_name",
                        "pw_passwd",
                        "pw_uid",
                        "pw_gid",
                        "pw_gecos",
                        "pw_dir",
                        "pw_shell",
                    ],
                    vec![
                        Type::Str,
                        Type::Str,
                        Type::Int,
                        Type::Int,
                        Type::Str,
                        Type::Str,
                        Type::Str,
                    ],
                );
                return Ok(self.ordered_builtin(
                    Builtin::process(ir::ProcessOperation::AccountLookup { by_name }),
                    entry,
                    args,
                ));
            }
            Some(Binding::Intrinsic(Intrinsic::Named("shutil.get_terminal_size"))) => {
                let pair = self.types.tuple(vec![Type::Int, Type::Int]);
                let default = Expr {
                    ty: pair,
                    kind: ExprKind::Tuple(vec![Expr::integer(80), Expr::integer(24)]),
                };
                let params =
                    [
                        ParameterKind::PositionalOrKeyword.parameter(
                            "fallback",
                            pair,
                            Some(default),
                        ),
                    ];
                let args = self.arguments(call, &params, None)?;
                let size = self.types.struct_sequence(
                    "os.terminal_size",
                    &["columns", "lines"],
                    vec![Type::Int; 2],
                );
                return Ok(self.ordered_builtin(
                    Builtin::process(ir::ProcessOperation::TerminalSize),
                    size,
                    args,
                ));
            }
            Some(Binding::Intrinsic(Intrinsic::Named("os.walk"))) => return self.os_walk(call),
            Some(Binding::Intrinsic(Intrinsic::Named("dataclasses.replace"))) => {
                return self.replace_dataclass(call);
            }
            Some(Binding::Intrinsic(Intrinsic::Named("ast.parse"))) => {
                return self.python_ast_parse(call);
            }
            Some(Binding::Intrinsic(Intrinsic::Named(name))) => {
                if let Some(member) = name.strip_prefix("math.")
                    && self
                        .graph
                        .session
                        .is_stdlib_function(self.module, callee, "math", member)
                {
                    return self.scalar_math(call, name);
                }
                return Err(self.unsupported_builtin(name, &call));
            }
            Some(Binding::Intrinsic(Intrinsic::AttrGetter)) => {
                return Err(self.runtime_attrgetter(&call));
            }
            Some(Binding::Intrinsic(Intrinsic::LengthHint)) => {
                return self.cursor_length_hint(call);
            }
            Some(Binding::Intrinsic(Intrinsic::ShallowCopy)) => return self.shallow_copy(call),
            Some(Binding::Intrinsic(Intrinsic::DeepCopy)) => return self.deep_copy(call),
            Some(Binding::Intrinsic(Intrinsic::CopyReplace)) => return self.copy_replace(call),
            Some(Binding::Intrinsic(Intrinsic::Combinatorial(op))) => {
                return self.combinatorial_cursor(call, op);
            }
            Some(Binding::Intrinsic(Intrinsic::Heap(op, reverse))) => {
                return self.heap_call(call, op, reverse);
            }
            Some(Binding::Intrinsic(Intrinsic::Chain)) => return self.list_chain(call),
            Some(Binding::Intrinsic(Intrinsic::Batched)) => return self.batched_cursor(call),
            Some(Binding::Intrinsic(Intrinsic::ZipLongest)) => {
                return Err(error(
                    self.source,
                    &call,
                    "zip_longest requires immediate iteration",
                ));
            }
            Some(Binding::Intrinsic(Intrinsic::Repeat)) => return self.repeat_cursor(call),
            Some(Binding::Intrinsic(Intrinsic::Tee)) => return self.tee_cursor(call),
            Some(Binding::Intrinsic(Intrinsic::Count)) => return self.count_cursor(call),
            Some(Binding::Intrinsic(Intrinsic::Islice | Intrinsic::Cycle)) => {
                return self.source_adapter(call);
            }
            Some(Binding::Intrinsic(Intrinsic::GroupBy)) => {
                return Err(error(
                    self.source,
                    &call,
                    "groupby requires direct for iteration with an immediate list(group)",
                ));
            }
            Some(Binding::Intrinsic(Intrinsic::LazyAdapter(_))) => {
                return Err(error(
                    self.source,
                    &call,
                    "this itertools iterator requires an immediate consumer such as for or list",
                ));
            }
            Some(Binding::Intrinsic(Intrinsic::GetEnv)) => {
                // An ordinary POSIX environment can contain surrogate-escaped text
                // and getenv returns its default by identity, regardless of its type.
                if cfg!(unix) && self.graph.command_startup.is_some() {
                    return Err(self.unsupported_builtin("os.getenv", &call));
                }
                return self.environ_get(call);
            }
            Some(Binding::Intrinsic(Intrinsic::Strerror)) => {
                self.reject_builtin_keywords(call)?;
                let Some([code]) = call.arguments().args().as_array() else {
                    return Err(error(
                        self.source,
                        &call,
                        "os.strerror requires one integer",
                    ));
                };
                return Ok(Expr {
                    ty: Type::Str,
                    kind: ExprKind::Builtin(
                        Builtin::process(ir::ProcessOperation::Strerror),
                        vec![self.expr_expected(code, Type::Int)?],
                    ),
                });
            }
            Some(Binding::Intrinsic(Intrinsic::Readiness(op))) => {
                return self.readiness_call(call, op);
            }
            Some(Binding::Intrinsic(Intrinsic::Fd(op))) => return self.fd_call(call, op),
            Some(Binding::Intrinsic(Intrinsic::Credential(name))) => {
                return self.credential_call(call, name);
            }
            Some(Binding::Intrinsic(Intrinsic::GetCwd { bytes })) => {
                self.arguments(call, &[], None)?;
                return Ok(paths::current_directory(bytes));
            }
            Some(Binding::Intrinsic(Intrinsic::Popen)) => return self.popen(call, None),
            Some(Binding::Intrinsic(Intrinsic::PopenCleanup)) => {
                self.arguments(call, &[], None)?;
                return Ok(Expr {
                    ty: Type::None,
                    kind: ExprKind::Builtin(
                        Builtin::process(ir::ProcessOperation::PopenCleanup),
                        vec![],
                    ),
                });
            }
            Some(Binding::Intrinsic(Intrinsic::SubprocessCall)) => {
                return self.popen(call, Some(false));
            }
            Some(Binding::Intrinsic(Intrinsic::SubprocessCheckCall)) => {
                return self.popen(call, Some(true));
            }
            Some(Binding::Intrinsic(Intrinsic::SubprocessList2Cmdline)) => {
                return self.subprocess_list2cmdline(call);
            }
            Some(Binding::Intrinsic(Intrinsic::Random(op))) => return self.random_call(op, call),
            Some(Binding::Intrinsic(Intrinsic::RandomChoice { secure })) => {
                return self.random_choice(call, secure);
            }
            Some(Binding::Intrinsic(Intrinsic::Makedirs)) => {
                return self.make_directory(call, true);
            }
            Some(Binding::Intrinsic(Intrinsic::DiskUsage)) => {
                let params =
                    [ParameterKind::PositionalOrKeyword.parameter("path", Type::Str, None)];
                let args = self.arguments_with(call, &params, None, |checker, _, node| {
                    checker.fspath_argument(node)
                })?;
                let ty = self.types.namedtuple_layout(
                    crate::types::TupleOrigin::LibraryNamedTuple(
                        "usage",
                        &["total", "used", "free"],
                    ),
                    vec![Type::Int; 3],
                );
                return Ok(self.ordered_builtin(
                    Builtin::Path(ir::PathOperation::DiskUsage),
                    ty,
                    args,
                ));
            }
            Some(Binding::Intrinsic(Intrinsic::Which)) => return self.shutil_which(call),
            Some(Binding::Intrinsic(Intrinsic::RmTree)) => return self.shutil_rmtree(call),
            Some(Binding::Intrinsic(Intrinsic::CopyTree)) => return self.shutil_copytree(call),
            Some(Binding::Intrinsic(Intrinsic::Move)) => return self.shutil_move(call, false),
            Some(Binding::Intrinsic(Intrinsic::DestInSrc)) => return self.shutil_move(call, true),
            Some(Binding::Intrinsic(Intrinsic::IgnorePatterns)) => {
                return self.shutil_ignore_patterns(call);
            }
            Some(Binding::Intrinsic(Intrinsic::Copy(op))) => return self.shutil_copy(op, call),
            Some(Binding::Intrinsic(
                symbol @ (Intrinsic::FsPath
                | Intrinsic::FsDecode
                | Intrinsic::FsEncode
                | Intrinsic::PosixNormcase),
            )) => {
                return self.public_fspath(call, symbol);
            }
            Some(Binding::Intrinsic(Intrinsic::LogFormatter)) => return self.log_formatter(call),
            Some(Binding::Intrinsic(Intrinsic::TracebackPrintExc)) => {
                if !call.arguments().args().is_empty() || !call.arguments().keywords().is_empty() {
                    return Err(self.unsupported_builtin("traceback.print_exc", &call));
                }
                let args = self.arguments(call, &[], None)?;
                return Ok(self.ordered_builtin(
                    Builtin::Logging(ir::LogOperation::PrintActiveException),
                    Type::None,
                    args,
                ));
            }
            Some(Binding::Intrinsic(Intrinsic::HandlerLock)) => {
                let args = self.arguments(call, &[], None)?;
                return Ok(self.ordered_builtin(
                    Builtin::Logging(ir::LogOperation::LockNew),
                    Type::HandlerLock,
                    args,
                ));
            }
            Some(Binding::Intrinsic(
                op @ (Intrinsic::HandlerRename
                | Intrinsic::HandlerLookup
                | Intrinsic::HandlerNames
                | Intrinsic::FileEncodingUsesUtf8
                | Intrinsic::HandlerFallback
                | Intrinsic::PrintActiveException),
            )) => {
                return self.handler_operation(op, call);
            }
            Some(Binding::Intrinsic(Intrinsic::MakeLogRecord)) => {
                return self.make_log_record(call);
            }
            Some(Binding::Intrinsic(Intrinsic::LogRecord)) => return self.log_record(call),
            Some(Binding::Intrinsic(Intrinsic::GetLogger)) => return self.get_logger(call),
            Some(Binding::Intrinsic(Intrinsic::Logger)) => return self.new_logger(call),
            Some(Binding::Intrinsic(Intrinsic::LogManager)) => return self.new_log_manager(call),
            Some(Binding::Intrinsic(
                symbol @ (Intrinsic::AddLevelName
                | Intrinsic::GetLevelName
                | Intrinsic::LoggingDisable
                | Intrinsic::LevelNamesMapping),
            )) => return self.logging_levels(symbol, call),
            Some(Binding::Intrinsic(Intrinsic::TimedFileHandler)) => {
                return self.timed_handler(call);
            }
            Some(Binding::Intrinsic(Intrinsic::ClockTime)) => return self.clock_time(call),
            Some(Binding::Intrinsic(Intrinsic::Calendar(kind))) => {
                return self.calendar_constructor(kind, call);
            }
            Some(Binding::Intrinsic(
                which @ (Intrinsic::EmailParseDate
                | Intrinsic::EmailFormatDateTime
                | Intrinsic::EmailFormatDate),
            )) => {
                return self.email_date(which, call);
            }
            Some(Binding::Intrinsic(Intrinsic::BasicConfig)) => {
                return self.configure_logging(call);
            }
            Some(Binding::Intrinsic(Intrinsic::DictConfig)) => {
                return self.logging_dictionary_config(call);
            }
            Some(Binding::Intrinsic(Intrinsic::FileConfig)) => {
                return self.logging_file_config(call);
            }
            Some(Binding::Intrinsic(Intrinsic::LogEmit(level))) => {
                return self.root_log(level, call);
            }
            Some(Binding::Intrinsic(Intrinsic::Linecache(op)))
                if op != ir::LinecacheOperation::Cache =>
            {
                return self.linecache_call(op, call);
            }
            Some(Binding::Intrinsic(Intrinsic::InspectIsMethodDescriptor)) => {
                return self.is_method_descriptor(call);
            }
            Some(Binding::Intrinsic(Intrinsic::InspectCoroutine { mark })) => {
                return self.inspect_coroutine(call, mark);
            }
            Some(Binding::Intrinsic(Intrinsic::InspectGetattrStatic)) => {
                return self.static_attribute(call);
            }
            Some(Binding::Intrinsic(Intrinsic::CsvReader(rows))) => {
                return self.csv_reader(call, rows);
            }
            Some(Binding::Intrinsic(Intrinsic::CsvWriter)) => return self.csv_writer(call),
            Some(Binding::Intrinsic(Intrinsic::FormatterParser)) => {
                return self.format_cursor(call, false);
            }
            Some(Binding::Intrinsic(Intrinsic::FormatterFieldNameSplit)) => {
                return self.format_cursor(call, true);
            }
            Some(Binding::Intrinsic(Intrinsic::RegexCompile)) => return self.compile_regex(call),
            Some(Binding::Intrinsic(Intrinsic::WarningEmit)) => return self.emit_warning(call),
            Some(Binding::Intrinsic(Intrinsic::WarningFilter { simple })) => {
                return self.warning_filter(call, simple);
            }
            Some(Binding::Intrinsic(Intrinsic::WarningDisplay { show })) => {
                return self.warning_display(call, show);
            }
            Some(Binding::Intrinsic(Intrinsic::WarningReset)) => {
                self.arguments(call, &[], None)?;
                return Ok(Expr {
                    ty: Type::None,
                    kind: ExprKind::Builtin(Builtin::WarningReset, vec![]),
                });
            }
            Some(Binding::Intrinsic(Intrinsic::ClockConverter(utc))) => {
                return self.clock_parts(call, utc);
            }
            Some(Binding::Intrinsic(Intrinsic::Mktime)) => return self.mktime(call),
            Some(Binding::Intrinsic(Intrinsic::StructTime)) => return self.struct_time_new(call),
            Some(Binding::Intrinsic(Intrinsic::MathFmod)) => return self.math_fmod(call),
            Some(Binding::Intrinsic(op)) if let Some((name, builtin)) = op.unary_float_math() => {
                self.reject_builtin_keywords(call)?;
                let Some([arg]) = call.arguments().args().as_array() else {
                    return Err(error(
                        self.source,
                        &call,
                        &format!("{name} takes one number"),
                    ));
                };
                let value = self.expr(arg)?;
                return math::unary_float_builtin(builtin, value).ok_or_else(|| {
                    error(
                        self.source,
                        &arg,
                        &format!("{name} requires an integer or float"),
                    )
                });
            }
            Some(Binding::Intrinsic(Intrinsic::TimeSleep)) => {
                self.reject_builtin_keywords(call)?;
                let Some([arg]) = call.arguments().args().as_array() else {
                    return Err(error(self.source, &call, "time.sleep takes one number"));
                };
                let value = self.expr(arg)?;
                let seconds = match value.ty {
                    Type::Float => value,
                    Type::Int | Type::Bool => Expr {
                        ty: Type::Float,
                        kind: ExprKind::Builtin(Builtin::Float(None), vec![value]),
                    },
                    _ => {
                        return Err(error(
                            self.source,
                            &arg,
                            "time.sleep requires an integer or float",
                        ));
                    }
                };
                return Ok(Expr {
                    ty: Type::None,
                    kind: ExprKind::Builtin(Builtin::TimeSleep, vec![seconds]),
                });
            }
            Some(Binding::Intrinsic(Intrinsic::WallTime)) if call.arguments().is_empty() => {
                return Ok(Expr {
                    ty: Type::Float,
                    kind: ExprKind::Builtin(Builtin::WallTime, vec![]),
                });
            }
            Some(Binding::Intrinsic(Intrinsic::MonotonicTime { nanos }))
                if call.arguments().is_empty() =>
            {
                return Ok(Expr {
                    ty: if nanos { Type::Int } else { Type::Float },
                    kind: ExprKind::Builtin(Builtin::MonotonicTime { nanos }, vec![]),
                });
            }
            Some(Binding::Intrinsic(Intrinsic::Ndiff)) => {
                return Err(error(
                    self.source,
                    &call,
                    "ndiff requires immediate materialization",
                ));
            }
            Some(Binding::Intrinsic(Intrinsic::PatchSet)) => return self.parse_patch(call),
            Some(Binding::Intrinsic(Intrinsic::RegexSearch)) => {
                return self.search_regex(call, Builtin::RegexSearch(None));
            }
            Some(Binding::Intrinsic(Intrinsic::RegexMatchStart)) => {
                return self.search_regex(call, Builtin::RegexMatchStart(None));
            }
            Some(Binding::Intrinsic(Intrinsic::Fnmatch(operation))) => {
                return self.fnmatch_call(operation, call);
            }
            Some(Binding::Intrinsic(Intrinsic::RegexSub { counted })) => {
                return self.sub_regex(call, counted);
            }
            Some(Binding::Intrinsic(Intrinsic::RegexFullMatch)) => {
                return self.search_regex(call, Builtin::RegexFullMatch);
            }
            Some(Binding::Intrinsic(Intrinsic::RegexFindIter)) => {
                return self.search_regex(call, Builtin::RegexFindIter);
            }
            Some(Binding::Intrinsic(Intrinsic::RegexEscape)) => return self.escape_regex(call),
            Some(Binding::Intrinsic(Intrinsic::RegexPurge)) => {
                if !call.arguments().is_empty() {
                    return Err(error(self.source, &call, "re.purge takes no arguments"));
                }
                return Ok(Expr {
                    ty: Type::None,
                    kind: ExprKind::Builtin(Builtin::RegexPurge, vec![]),
                });
            }
            Some(Binding::Intrinsic(Intrinsic::RegexRuns { split })) => {
                return self.regex_runs(call, split);
            }
            Some(Binding::Intrinsic(
                intrinsic @ (Intrinsic::GetSitePackages
                | Intrinsic::GetSysconfigVar
                | Intrinsic::GetSysconfigPaths
                | Intrinsic::GetSysconfigPath),
            )) if self.graph.python_layout.is_some() => {
                return self.installation_call(intrinsic, call);
            }
            Some(Binding::Intrinsic(
                intrinsic @ (Intrinsic::GetSysconfigPath | Intrinsic::OsPathExists),
            )) => {
                return self.system_path_call(intrinsic, call);
            }
            Some(Binding::Intrinsic(Intrinsic::BinasciiUnhexlify(name))) => {
                return self.binascii_unhexlify(call, name);
            }
            Some(Binding::Intrinsic(Intrinsic::Adler32)) => return self.adler32(call),
            Some(Binding::Intrinsic(
                op @ (Intrinsic::BinasciiDecode | Intrinsic::BinasciiEncode),
            )) => {
                return self.binascii_base64(call, op == Intrinsic::BinasciiDecode);
            }
            Some(Binding::Intrinsic(op @ (Intrinsic::Base64Encode | Intrinsic::Base64Decode))) => {
                return self.base64_codec(call, op == Intrinsic::Base64Decode);
            }
            Some(Binding::Intrinsic(Intrinsic::UrlsafeB64encode)) => {
                let args = self.arguments(call, &[parameter("s", Type::Bytes, None)], None)?;
                return Ok(self.ordered_builtin(Builtin::UrlsafeB64encode, Type::Bytes, args));
            }
            Some(Binding::Intrinsic(Intrinsic::UrlJoin)) => return self.url_join(call),
            Some(Binding::Intrinsic(Intrinsic::ParseQuery { grouped })) => {
                return self.parse_query(call, grouped);
            }
            Some(Binding::Intrinsic(Intrinsic::UrlSplit)) => return self.url_split(call),
            Some(Binding::Intrinsic(Intrinsic::UrlUnsplit)) => return self.url_unsplit(call),
            Some(Binding::Intrinsic(Intrinsic::UrlEncode)) => return self.url_encode(call),
            Some(Binding::Intrinsic(Intrinsic::QuoteFromBytes)) => {
                return self.url_quote_from_bytes(call);
            }
            Some(Binding::Intrinsic(
                op @ (Intrinsic::Quote | Intrinsic::QuotePlus | Intrinsic::Unquote),
            )) => {
                return self.url_quoting(call, op);
            }
            Some(Binding::Intrinsic(Intrinsic::ShlexSplit)) => {
                return self.shlex_split(call);
            }
            Some(Binding::Intrinsic(op @ (Intrinsic::ShlexQuote | Intrinsic::ShlexJoin))) => {
                return self.shlex_call(call, op);
            }
            Some(Binding::Intrinsic(Intrinsic::TemporaryFile)) => return self.temporary_file(call),
            _ => {}
        }
        if binding == Some(Binding::Intrinsic(Intrinsic::TemporaryDirectory)) {
            return self.directory_manager(call);
        }
        if matches!(binding, Some(Binding::Intrinsic(Intrinsic::SubprocessRun))) {
            return self.process_run(call);
        }
        if let Some(Binding::Intrinsic(Intrinsic::ShellOutput { status })) = binding {
            return self.shell_output(call, status);
        }
        if binding == Some(Binding::Intrinsic(Intrinsic::CheckOutput)) {
            return self.process_check_output(call);
        }
        let attribute = member_call.map(|(attr, name)| (attr, name, self.resolve(attr.value())));
        if let Some((attr, member_name, base)) = attribute {
            if base == Some(Binding::Intrinsic(Intrinsic::Path))
                && matches!(member_name, "cwd" | "home")
            {
                return self.path_class_directory(call, member_name);
            }
            if let Some(Binding::Intrinsic(
                mapping @ (Intrinsic::Environ | Intrinsic::EnvironBytes),
            )) = base
            {
                return self.environ_method(attr, call, mapping == Intrinsic::EnvironBytes);
            }
            if base
                == Some(Binding::Intrinsic(Intrinsic::Calendar(
                    ir::CalendarType::DateTime,
                )))
            {
                match member_name {
                    "fromisoformat" => return self.datetime_fromisoformat(call),
                    "now" => return self.calendar_now(call),
                    "combine" => return self.calendar_combine(call),
                    _ => {}
                }
            }
            self.calendar_class_attribute(attr, base)?;
        }
        if let Some(class) = self.class_reference_with_binding(callee, || binding) {
            return self.construct(call, class);
        }
        if let Some(Binding::Intrinsic(Intrinsic::PosixPath(operation))) = binding {
            return self.posix_path(call, operation);
        }
        if matches!(binding, Some(Binding::Intrinsic(Intrinsic::Path))) {
            return self.path_constructor(call, Type::Path);
        }
        if let Some(Binding::Intrinsic(Intrinsic::PurePath(flavor))) = binding {
            return self.path_constructor(call, Type::PurePath(flavor));
        }
        if matches!(binding, Some(Binding::Intrinsic(Intrinsic::JsonDecode))) {
            return self.json_decode(call);
        }
        if binding == Some(Binding::Intrinsic(Intrinsic::JsonEncoderClass)) {
            let flag = |name, default| {
                ParameterKind::KeywordOnly.parameter(name, Type::Bool, Some(Expr::boolean(default)))
            };
            let args = self.arguments(
                call,
                &[
                    flag("ensure_ascii", true),
                    flag("allow_nan", true),
                    flag("sort_keys", false),
                ],
                None,
            )?;
            return Ok(self.ordered_builtin(Builtin::JsonEncoderNew, Type::JsonEncoder, args));
        }
        if binding == Some(Binding::Intrinsic(Intrinsic::JsonDecoderClass)) {
            self.reject_builtin_keywords(call)?;
            if !call.arguments().args().is_empty() {
                return Err(error(
                    self.source,
                    &call,
                    "JSONDecoder expects keyword-only options",
                ));
            }
            return Ok(Expr {
                ty: Type::JsonDecoder,
                kind: ExprKind::Builtin(Builtin::JsonDecoderNew, vec![]),
            });
        }
        if let Some(Binding::Intrinsic(operation @ (Intrinsic::JsonLoads | Intrinsic::JsonLoad))) =
            binding
        {
            return self.json_loads(call, operation == Intrinsic::JsonLoad);
        }
        if let Some(Binding::Intrinsic(op @ (Intrinsic::TomllibLoad | Intrinsic::TomllibLoads))) =
            binding
        {
            return self.tomllib_select(call, op, vec![], None);
        }
        if matches!(binding, Some(Binding::Intrinsic(Intrinsic::TomlDecode))) {
            return self.toml_decode(call);
        }
        if let Some(Binding::Intrinsic(
            op @ (Intrinsic::JsonEncode | Intrinsic::JsonDumps | Intrinsic::JsonDump),
        )) = binding
        {
            return self.json_encode(call, op);
        }

        let gzip = binding == Some(Binding::Intrinsic(Intrinsic::GzipOpen));
        let imported_open = binding == Some(Binding::Intrinsic(Intrinsic::BuiltinsOpen))
            && match callee.classify() {
                ast::ExprKind::Name(name) => !self.names.contains_key(name.id()),
                ast::ExprKind::Attribute(attr) => attr
                    .value()
                    .as_name_expr()
                    .is_some_and(|name| !self.names.contains_key(name.id())),
                _ => false,
            };
        if gzip || imported_open || self.unshadowed_builtin(callee, "open") {
            return self.open(call, gzip);
        }
        if self.unshadowed_builtin(callee, "issubclass") {
            let builtin_error = |expr: ast::Expr<'_>| match self.collection_binding(expr) {
                Some(Binding::Intrinsic(_)) => self.exception_category(expr),
                None if let ast::ExprKind::Name(name) = expr.classify()
                    && self.unshadowed_builtin(expr, name.id()) =>
                {
                    exception_kind(name.id())
                }
                _ => None,
            };
            if call.arguments().keywords().is_empty()
                && let Some([child, parent]) = call.arguments().args().as_array()
                && let (Some(child), Some(parent)) = (builtin_error(child), builtin_error(parent))
            {
                return Ok(Expr {
                    ty: Type::Bool,
                    kind: ExprKind::Builtin(Builtin::ExceptionSubclass(child, parent), vec![]),
                });
            }
            if call.arguments().keywords().is_empty()
                && let Some([child, parent]) = call.arguments().args().as_array()
                && let (Some(child), Some(parent)) =
                    (self.class_reference(child), self.class_reference(parent))
            {
                let result = self.classes.declarations.subclass(child, parent);
                return Ok(Expr::boolean(result));
            }
            if let Some(answer) = self.mapping_issubclass(call)? {
                return Ok(answer);
            }
        }
        if self.unshadowed_builtin(callee, "isinstance") {
            return self.isinstance(call);
        }
        if self.unshadowed_builtin(callee, "issubclass") {
            return self.issubclass(call);
        }
        if let Some(kind) = self.exception_category_with_binding(callee, || binding) {
            return self.simple_exception(call, kind);
        }
        if let Some(binding) = binding {
            if binding == Binding::Intrinsic(Intrinsic::AsDict) {
                return self.scalar_asdict(call);
            }
            if binding == Binding::Intrinsic(Intrinsic::BuiltinsPrint) {
                return self.named_builtin_call(call, "print");
            }
            if matches!(
                binding,
                Binding::Value(_)
                    | Binding::MemberValue(..)
                    | Binding::ConditionalValue
                    | Binding::Intrinsic(Intrinsic::DefaultDict | Intrinsic::FutureFeature)
            ) {
                let callable = self.expr(callee)?;
                return self.invoke(call, callable);
            }
            if binding == Binding::RuntimeClass {
                return Err(self.unsupported_builtin("a class defined in a module guard", &call));
            }
            let Binding::Definition(definition) = binding else {
                return Err(error(self.source, &call, "a module is not callable"));
            };
            if self.graph.is_unittest_main(definition) {
                return self.unittest_main(call, definition.module);
            }
            let signature = self.functions.get(&definition).ok_or_else(|| {
                error(self.source, &call, "definition is not a callable function")
            })?;
            if let Some(&item) = self.classes.producer_items.get(&signature.id) {
                // Registration checks every suspension site and fixes the
                // yielded word layout. All aliases share the same lazy frame.
                let frame = self.source_call(call, signature, None, 0)?;
                let element = self.producer_element(call, signature, item)?;
                return Ok(Expr {
                    ty: self.types.cursor(element),
                    kind: ExprKind::Builtin(Builtin::GeneratorCursor, vec![frame]),
                });
            }
            let signature = self.buffer_call(call, signature)?;
            let value = self.source_call(call, signature, None, 0)?;

            return Ok(value);
        }
        if matches!(callee.classify(), ast::ExprKind::Name(name) if self.names.contains_key(name.id()))
            || !matches!(
                callee.classify(),
                ast::ExprKind::Name(_) | ast::ExprKind::Attribute(_)
            )
        {
            let callable = self.expr(callee)?;
            if callable.ty == Type::CodecWriterClass {
                return self.codec_writer_new(callable, call);
            }
            return self.invoke(call, callable);
        }
        if let Some((attribute, member_name, base)) = attribute {
            let base_expr = attribute.value();
            if let Some(method) = ir::StrDescriptor::named(member_name)
                && self.unshadowed_builtin(base_expr, "str")
            {
                return self.invoke_descriptor(call, inspect::descriptor(method), method);
            }
            if let Some(class) = self.class_reference_with_binding(base_expr, || base) {
                if let Some(e) = self.exception_alias_call(call, attribute, class, None)? {
                    return Ok(e);
                }
                return self.class_method_call(call, attribute, class, None);
            }
            if base
                == Some(Binding::IntrinsicModule(
                    crate::modules::IntrinsicModule::Threading,
                ))
            {
                return Err(error(
                    self.source,
                    &attribute,
                    &format!(
                        "unsupported sealed standard-library export threading.{}",
                        attribute.attr()
                    ),
                ));
            }
            if member_name == "from_bytes" && self.unshadowed_builtin(base_expr, "int") {
                let params = [
                    parameter("bytes", Type::Bytes, None),
                    parameter("byteorder", Type::Str, Some(unpacking::string("big"))),
                ];
                let mut args = self.arguments(call, &params, None)?.into_formal_order();
                let little = match args.pop().unwrap().kind {
                    ExprKind::Str(s) if s == "big" => false,
                    ExprKind::Str(s) if s == "little" => true,
                    _ => {
                        return Err(error(
                            self.source,
                            &call,
                            "int.from_bytes byte order must be literal 'big' or 'little'",
                        ));
                    }
                };
                return Ok(Expr {
                    ty: Type::Int,
                    kind: ExprKind::Builtin(Builtin::IntFromBytes { little }, args),
                });
            }
            if member_name == "__hash__" && self.unshadowed_builtin(base_expr, "int") {
                let Some([arg]) = call.arguments().args().as_array() else {
                    return Err(error(
                        self.source,
                        &call,
                        "int.__hash__ requires one receiver",
                    ));
                };
                if !call.arguments().keywords().is_empty() {
                    return Err(error(
                        self.source,
                        &call,
                        "int.__hash__ takes no keyword arguments",
                    ));
                }
                let value = self.expr(arg)?;
                let receiver = self.coerce(self.integer_value(value), Type::Int, &arg)?;
                return Ok(Expr {
                    ty: Type::Int,
                    kind: ExprKind::Builtin(Builtin::IntHash, vec![receiver]),
                });
            }
            self.check_namedtuple_asdict(attribute, None)?;
            if receiver.is_none()
                && binding.is_none()
                && let ast::ExprKind::Name(module) = base_expr.classify()
                && let Some(Binding::IntrinsicModule(_)) = self.resolve(base_expr)
            {
                return Err(self.unsupported_builtin(
                    &format!("{}.{}", module.id(), attribute.attr()),
                    &attribute,
                ));
            }
            let receiver = match receiver {
                Some(value) => value,
                None => self.expr(base_expr)?,
            };
            if member_name == "count"
                && let ExprKind::Builtin(Builtin::Path(ir::PathOperation::Parts), mut operands) =
                    receiver.kind
            {
                self.reject_builtin_keywords(call)?;
                let Some([component]) = call.arguments().args().as_array() else {
                    return Err(error(
                        self.source,
                        &call,
                        "parts.count expects one component",
                    ));
                };
                operands.push(self.expr_expected(component, Type::Str)?);
                return Ok(paths::operation(
                    ir::PathOperation::CountPart,
                    Type::Int,
                    operands,
                ));
            }
            if receiver.ty == Type::Unrepresented {
                return Err(self.unsupported_call(call));
            }
            if matches!(receiver.ty, Type::NullContext(_)) {
                return match member_name {
                    "__enter__" if call.arguments().is_empty() => Ok(self.null_result(receiver)),
                    "__exit__"
                        if call.arguments().keywords().is_empty()
                            && matches!(
                                call.arguments()
                                    .args()
                                    .as_array()
                                    .map(|nodes| nodes.map(|node| node.classify())),
                                Some([
                                    ast::ExprKind::NoneLiteral(_),
                                    ast::ExprKind::NoneLiteral(_),
                                    ast::ExprKind::NoneLiteral(_)
                                ])
                            ) =>
                    {
                        Ok(self.evaluated_receiver(Some(receiver), Expr::none()))
                    }
                    _ => Err(self.unsupported_builtin("contextlib.nullcontext method", &call)),
                };
            }
            if member_name == "_replace"
                && let Some(origin @ crate::types::TupleOrigin::Declaration(_)) =
                    self.types.tuple_origin(receiver.ty)
                && let Some(declaration) = self.types.namedtuple_metadata(origin)
            {
                return self.namedtuple_replace(origin, &declaration, receiver, call);
            }
            self.check_namedtuple_asdict(attribute, Some(receiver.ty))?;
            if let Some(result) = self.url_result_method(&receiver, member_name, call)? {
                return Ok(result);
            }
            if let Some(layout) = self.types.dispatcher(receiver.ty) {
                return self.single_dispatch_method(call, attribute, receiver, layout);
            }
            if let Some(wrapped) = self.callable_attribute(&receiver, attribute)? {
                return self.invoke(call, wrapped);
            }
            if member_name == "func"
                && let Some(func) = self.partial_attribute(&receiver, "func")
            {
                return self.invoke(call, func);
            }
            if receiver.ty == Type::ModuleNamespace
                && member_name == "keys"
                && call.arguments().is_empty()
            {
                return Ok(errno::op(
                    ir::ErrnoOperation::Keys,
                    Type::StringKeys,
                    vec![receiver],
                ));
            }
            if matches!(receiver.ty, Type::FrozenStrings | Type::FrozenInts)
                && member_name == "copy"
                && call.arguments().is_empty()
            {
                return Ok(receiver);
            }
            if receiver.ty == Type::ImportException && member_name == "__init__" {
                return self.import_error(call, 41, Some(receiver));
            }
            let receiver = self.optional_stream(receiver, member_name);
            if let Type::NamedException(class) = receiver.ty
                && member_name == "__init__"
                && self.classes.declarations.definitions[class].positional_payload
            {
                // A bound repeat call runs only the validated store on the same
                // record. Do not reconstruct the exception or its args tuple.
                calls::reject_unpacking(call, self.source)?;
                let init = self.classes.methods[class]["__init__"].clone();
                return self.source_call(call, &init, Some(Self::exception_record(receiver)), 1);
            }
            if matches!(receiver.ty, Type::NamedException(_))
                && matches!(member_name, "__init__" | "__post_init__")
            {
                return Err(error(
                    self.source,
                    &call,
                    "reinitializing an existing exception payload is unsupported",
                ));
            }
            let receiver = Self::exception_record(receiver);
            let receiver = self.checked_record_receiver(Self::weak_target(receiver), attribute);
            if matches!(
                member_name,
                "pop" | "popitem" | "setdefault" | "clear" | "update"
            ) {
                self.require_writable_map(&receiver);
            }
            if let Some(value) = self.proxy_operation(&receiver, attribute, call)? {
                return Ok(value);
            }
            let receiver = match self.select_stream_member(receiver, attribute, Some(call))? {
                std::ops::ControlFlow::Break(value) => return Ok(value),
                std::ops::ControlFlow::Continue(receiver) => receiver,
            };
            if member_name == "get" && self.dict_or_record(receiver.ty).is_some() {
                return self.dict_or_record_get(receiver, attribute, call);
            }
            if let Type::Class(class) = receiver.ty {
                if self.classes.declarations.definitions[class]
                    .exception_aliases
                    .contains_key(member_name)
                {
                    return self
                        .exception_alias_call(call, attribute, class, Some(receiver))
                        .map(Option::unwrap);
                }
                if let Some(field) = self.classes.declarations.definitions[class]
                    .fields
                    .iter()
                    .position(|field| field.name == member_name)
                {
                    let ty = self.read_field_type(class, field)?;
                    if matches!(
                        ty,
                        Type::WeakProxy(_) | Type::Callable(_) | Type::FunctionValue
                    ) || matches!(ty, Type::Class(target) if self.classes.declares_call(target))
                        || self.types.payload(ty).is_some_and(|inner| {
                            matches!(inner, Type::Callable(_) | Type::FunctionValue)
                        })
                    {
                        let callable = self.loaded_field(attribute, receiver, field, ty);
                        return self.invoke(call, callable);
                    }
                }
                return self.class_method_call(call, attribute, class, Some(receiver));
            }
            if let Some(class) = self.tuple_class(receiver.ty)
                && self.classes.methods[class].contains_key(member_name)
            {
                return self.class_method_call(call, attribute, class, Some(receiver));
            }
            if let Type::IntEnum(class) | Type::StrEnum(class) | Type::Enum(class) = receiver.ty
                && self.classes.methods[class].contains_key(member_name)
            {
                return self.class_method_call(call, attribute, class, Some(receiver));
            }
            if member_name == "zfill"
                && matches!(
                    receiver.ty,
                    Type::Str | Type::StrLiteral(_) | Type::StrEnum(_)
                )
            {
                let copy = matches!(receiver.ty, Type::StrEnum(_));
                return self.zfill(Self::string_value(receiver), call, copy);
            }
            let receiver = Self::enum_text(receiver);
            if matches!(receiver.ty, Type::Document(_)) {
                return self.document_method(call, attribute, receiver);
            }
            if let Some((key, value)) = self.types.chainmap_entries(receiver.ty)
                && member_name == "get"
            {
                return self.chainmap_get(call, receiver, key, value);
            }
            if matches!(
                receiver.ty,
                Type::JsonRoot | Type::JsonValue | Type::JsonObject
            ) && member_name == "get"
            {
                return self.json_get(receiver, call);
            }
            let receiver = if matches!(
                member_name,
                "append" | "insert" | "remove" | "pop" | "extend" | "sort" | "clear" | "reverse"
            ) {
                self.mutation_receiver(receiver, &call)?
            } else {
                receiver
            };
            if receiver.ty.is_path() || receiver.ty == Type::PathInfo {
                return self.path_method(receiver, attribute, call);
            }
            if matches!(receiver.ty, Type::Popen(..) | Type::ActivePopen) {
                return self.popen_method(receiver, attribute, call);
            }
            if matches!(receiver.ty, Type::CompletedProcess(..)) {
                return self.process_method(receiver, attribute, call);
            }
            if matches!(receiver.ty, Type::Coroutine(_)) && member_name == "send" {
                return Err(self.unsupported_builtin("coroutine.send", &call));
            }
            if matches!(
                receiver.ty,
                Type::TaskGroup | Type::EventLoop | Type::Task(_)
            ) {
                return self.task_method(receiver, attribute, call);
            }
            if numeric::is_buffer(receiver.ty) {
                return self.numeric_method(receiver, member_name, call);
            }
            if receiver.ty == Type::ByteArray {
                let mut args = vec![receiver];
                let method = match (
                    member_name,
                    call.arguments().args(),
                    call.arguments().keywords(),
                ) {
                    ("append", items0, items1)
                        if let Some([arg]) = items0.as_array()
                            && let Some([]) = items1.as_array() =>
                    {
                        let value = self.expr(arg)?;
                        if !matches!(value.ty, Type::Int | Type::Bool | Type::IntEnum(_)) {
                            return Err(self.unsupported_builtin("bytearray.append", &call));
                        }
                        args.push(self.index_value(value, &arg)?);
                        Builtin::ByteArrayAppend
                    }
                    ("extend", items0, items1)
                        if let Some([arg]) = items0.as_array()
                            && let Some([]) = items1.as_array() =>
                    {
                        let value = self.expr(arg)?;
                        if !matches!(value.ty, Type::Bytes | Type::ByteArray) {
                            return Err(self.unsupported_builtin("bytearray.extend", &call));
                        }
                        args.push(value);
                        Builtin::ByteArrayExtend { augmented: false }
                    }
                    ("reverse", items0, items1)
                        if let Some([]) = items0.as_array()
                            && let Some([]) = items1.as_array() =>
                    {
                        Builtin::ByteArrayReverse
                    }
                    _ => return Err(self.unsupported_builtin("bytearray method", &call)),
                };
                return Ok(Expr {
                    ty: Type::None,
                    kind: ExprKind::Builtin(method, args),
                });
            }
            if let Some(element) = self.types.deque_element(receiver.ty) {
                return self.deque_method(call, attribute, receiver, element);
            }
            if let Type::BinaryStruct(id) = receiver.ty {
                return self.binary_struct_call(call, member_name, Some((receiver, id)));
            }
            if receiver.ty == Type::CsvRow {
                if member_name == "get"
                    && let Some([key]) = call.arguments().args().as_array()
                    && call.arguments().keywords().is_empty()
                {
                    return self.csv_field(receiver, key, false);
                }
                return Err(error(
                    self.source,
                    &call,
                    "CSV rows support subscripting and get(key) only",
                ));
            }
            if receiver.ty == Type::CsvWriter {
                return self.csv_write(call, member_name, receiver);
            }
            if matches!(receiver.ty, Type::Union(_))
                && matches!(
                    self.types.members(receiver.ty).as_deref(),
                    Some(
                        [Type::RegexPattern, Type::RegexBytesPattern]
                            | [Type::RegexMatch, Type::RegexBytesMatch]
                    )
                )
            {
                return self.regex_union_method(receiver, attribute, call);
            }
            if matches!(
                receiver.ty,
                Type::RegexPattern
                    | Type::RegexMatch
                    | Type::RegexBytesPattern
                    | Type::RegexBytesMatch
            ) || matches!(
                self.types.payload(receiver.ty),
                Some(Type::RegexMatch | Type::RegexBytesMatch)
            ) {
                return self.regex_method(receiver, attribute, call);
            }
            if matches!(receiver.ty, Type::Str | Type::StrLiteral(_)) && member_name == "encode" {
                return self.str_encode(Self::string_value(receiver), call);
            }
            if receiver.ty == Type::Bytes
                && let Some(mode) = text::strip_mode(member_name)
            {
                let chars = self.types.optional(Type::Bytes);
                let params = [ParameterKind::PositionalOnly.parameter(
                    "chars",
                    chars,
                    Some(Expr::absent(chars)),
                )];
                let args = self.arguments(call, &params, Some(receiver))?;
                return Ok(self.ordered_builtin(Builtin::BytesStrip(mode), Type::Bytes, args));
            }
            if receiver.ty == Type::Bytes && member_name == "split" {
                let params = text::split_parameters(self.types.optional(Type::Bytes));
                let args = self.arguments(call, &params, Some(receiver))?;
                let returns = self.types.list(Type::Bytes);
                return Ok(self.ordered_builtin(Builtin::BytesSplit, returns, args));
            }
            if receiver.ty == Type::Bytes && member_name == "decode" {
                if call.arguments().keywords().is_empty() {
                    let builtin = match call.arguments().args() {
                        items0 if let Some([]) = items0.as_array() => Some(Builtin::Decode),
                        items0
                            if let Some([ast::ExprKind::StringLiteral(s)]) = items0
                                .as_array()
                                .map(|nodes| nodes.map(|node| node.classify())) =>
                        {
                            codecs::bytes_decoder(s.value().to_str())
                                .filter(|op| matches!(op, Builtin::Decode | Builtin::DecodeAscii))
                        }
                        _ => None,
                    };
                    if let Some(builtin) = builtin {
                        return Ok(Expr {
                            ty: Type::Str,
                            kind: ExprKind::Builtin(builtin, vec![receiver]),
                        });
                    }
                }
                if !call.arguments().args().is_empty()
                    || call
                        .arguments()
                        .keywords()
                        .iter()
                        .any(|kw| kw.arg().as_deref() == Some("encoding"))
                {
                    let params = [
                        parameter("encoding", Type::Str, None),
                        parameter("errors", Type::Str, Some(unpacking::string("strict"))),
                    ];
                    // Evaluate the input, encoding and error policy once in
                    // source order before the codec lookup can raise.
                    let mut args = self.arguments(call, &params, Some(receiver))?;
                    let mut scope = calls::ArgumentScope::default();
                    for value in &mut args.values {
                        *value = scope.hold(self, std::mem::replace(value, Expr::none()));
                    }
                    let [data, name, errors]: [Expr; 3] = args
                        .into_formal_order()
                        .try_into()
                        .unwrap_or_else(|_| unreachable!());
                    let codec = Expr {
                        ty: Type::CodecInfo,
                        kind: ExprKind::Builtin(Builtin::CodecLookup, vec![name]),
                    };
                    return Ok(scope.finish(Expr {
                        ty: Type::Str,
                        kind: ExprKind::Builtin(Builtin::CodecDecode, vec![codec, data, errors]),
                    }));
                }
            }
            if receiver.ty == Type::CodecInfo {
                return self.codec_method(receiver, attribute, call);
            }
            if receiver.ty == Type::Poll {
                return self.poll_method(receiver, attribute, call);
            }
            if matches!(receiver.ty, Type::Thread | Type::ThreadLock) {
                return self.thread_method(receiver, attribute, call);
            }
            if matches!(receiver.ty, Type::ThreadPool | Type::Future(_)) {
                return self.pool_method(receiver, attribute, call);
            }
            if receiver.ty == Type::Socket {
                return self.socket_method(receiver, attribute, call);
            }
            if receiver.ty == Type::CodecWriter {
                return self.codec_writer_method(receiver, attribute, call);
            }
            let method = member_name;
            if receiver.ty == Type::Float && method == "hex" {
                return Err(self.unsupported_builtin("float.hex", &call));
            }
            if receiver.ty == Type::Float && method == "is_integer" && call.arguments().is_empty() {
                return Ok(Expr {
                    ty: Type::Bool,
                    kind: ExprKind::Builtin(Builtin::FloatIsInteger, vec![receiver]),
                });
            }
            if (method == "to_bytes"
                || (matches!(method, "bit_count" | "bit_length" | "__hash__")
                    && call.arguments().args().is_empty()
                    && call.arguments().keywords().is_empty()))
                && (matches!(receiver.ty, Type::Int | Type::Bool)
                    || self.types.is_bool_or_int(receiver.ty))
            {
                let receiver = self.integer_value(receiver);
                if method != "to_bytes" {
                    let builtin = match method {
                        "__hash__" => Builtin::IntHash,
                        "bit_count" => Builtin::IntBitCount,
                        _ => Builtin::IntBitLength,
                    };
                    return Ok(Expr {
                        ty: Type::Int,
                        kind: ExprKind::Builtin(builtin, vec![receiver]),
                    });
                }
                let params = [
                    parameter("length", Type::Int, Some(Expr::integer(1))),
                    parameter("byteorder", Type::Str, Some(unpacking::string("big"))),
                    ParameterKind::KeywordOnly.parameter(
                        "signed",
                        Type::Bool,
                        Some(Expr::boolean(false)),
                    ),
                ];
                let args = self
                    .arguments(call, &params, Some(receiver))
                    .map_err(|_| self.unsupported_builtin("int.to_bytes", &call))?;
                return Ok(self.ordered_builtin(Builtin::IntToBytes, Type::Bytes, args));
            }
            if receiver.ty == Type::SqliteConnection {
                return self.sqlite_method(receiver, method, call);
            }
            if receiver.ty == Type::Hash {
                return self.hash_method(receiver, attribute, call);
            }
            if receiver.ty == Type::JsonEncoder && member_name == "encode" {
                return self.json_encoder_method(receiver, call);
            }
            if receiver.ty == Type::JsonDecoder && member_name == "decode" {
                let args =
                    self.arguments(call, &[parameter("s", Type::Str, None)], Some(receiver))?;
                return Ok(self.ordered_builtin(Builtin::JsonDecoderDecode, Type::JsonRoot, args));
            }
            if receiver.ty == Type::ZipInfo
                && member_name == "is_dir"
                && call.arguments().is_empty()
            {
                return Ok(Expr {
                    ty: Type::Bool,
                    kind: ExprKind::Builtin(Builtin::ZipField(ir::ZipField::IsDir), vec![receiver]),
                });
            }
            if receiver.ty == Type::ZipFile {
                return self.zipfile_method(receiver, attribute, call);
            }
            if calendar::unsupported_member(receiver.ty, member_name) {
                return Err(self.unsupported_builtin("datetime instance member", &attribute));
            }
            if let Type::Calendar(kind) = receiver.ty {
                return self.calendar_method(kind, receiver, attribute, call);
            }
            if receiver.ty == Type::TimedFileHandler {
                return self.timed_method(receiver, attribute, call);
            }
            if receiver.ty == Type::LogFormatter {
                return self.formatter_method(receiver, attribute, call);
            }
            if receiver.ty == Type::LogRecord {
                return self.log_record_method(receiver, attribute, call);
            }
            if receiver.ty == Type::ExitStack {
                return self.exit_stack_method(receiver, member_name, call);
            }
            if receiver.ty == Type::HandlerLock {
                return self.handler_lock_method(receiver, member_name, call);
            }
            if receiver.ty == Type::Logger {
                return self.logger_method(receiver, attribute, call);
            }
            if matches!(receiver.ty, Type::Str | Type::StrLiteral(_) | Type::Bytes)
                && let Some(op) = text::search_operation(receiver.ty, member_name, call)
            {
                return self.search_method(receiver, op, call);
            }
            if matches!(
                member_name,
                "splitlines"
                    | "capitalize"
                    | "title"
                    | "swapcase"
                    | "casefold"
                    | "isalnum"
                    | "isascii"
                    | "isalpha"
                    | "isdecimal"
                    | "isdigit"
                    | "isnumeric"
                    | "isspace"
                    | "islower"
                    | "istitle"
                    | "isupper"
            ) && matches!(receiver.ty, Type::Str | Type::StrLiteral(_))
            {
                let value =
                    self.splitlines_or_unary_text(Self::string_value(receiver), member_name, call)?;
                return Ok(value);
            }
            if member_name == "expandtabs" && matches!(receiver.ty, Type::Str | Type::StrLiteral(_))
            {
                return self.expandtabs(Self::string_value(receiver), call);
            }
            if receiver.ty == Type::BuiltinClass
                && matches!(member_name, "removeprefix" | "removesuffix")
                && self.graph.session.is_known_class(
                    self.module,
                    base_expr,
                    ty_python_semantic::types::KnownClass::Str,
                )
            {
                return Err(self.unsupported_call(call));
            }
            if matches!(
                member_name,
                "lower" | "upper" | "index" | "partition" | "rpartition"
            ) && matches!(receiver.ty, Type::Str | Type::StrLiteral(_))
            {
                let value = self.text_method(Self::string_value(receiver), member_name, call)?;
                return Ok(value);
            }
            if member_name == "format" && matches!(receiver.ty, Type::Str | Type::StrLiteral(_)) {
                return self.string_format_call(Self::string_value(receiver), call, attribute);
            }
            if member_name == "translate" && matches!(receiver.ty, Type::Str | Type::StrLiteral(_))
            {
                return self.translate_method(Self::string_value(receiver), call);
            }
            if matches!(receiver.ty, Type::Str | Type::JsonRoot | Type::JsonValue) {
                match member_name {
                    "join" if receiver.ty == Type::Str => return self.join_call(receiver, call),
                    "replace" if receiver.ty == Type::Str => {
                        let value = self.replace_call(receiver, call)?;
                        return Ok(value);
                    }
                    "split" | "rsplit" | "strip" | "lstrip" | "rstrip" | "startswith"
                    | "endswith" | "find" | "partition" | "rpartition" => {
                        let name = member_name;
                        let receiver = if receiver.ty == Type::Str {
                            receiver
                        } else {
                            // Only a string in the JSON domain has these methods.
                            json::select(receiver, Type::Str, None, Some(unpacking::string(name)))
                        };
                        return self.text_method(receiver, name, call);
                    }
                    _ => {}
                }
            }
            if member_name == "__missing__" && self.types.is_default_sequence_dict(receiver.ty) {
                return self.defaultdict_missing(call, receiver, call.arguments().args());
            }
            if member_name == "get"
                && let Some(entries) = self.types.read_only_entries(receiver.ty)
            {
                return self.read_only_get(receiver, entries, call);
            }
            if self.types.is_counter(receiver.ty) {
                match member_name {
                    "elements" => return self.counter_elements(call, Some(receiver)),
                    "most_common" => return self.counter_most_common(call, Some(receiver)),
                    "update" => return self.counter(call, Some(receiver), None),
                    "subtract" => {
                        return self.counter_counts(call, Some(receiver), None, Binary::Subtract);
                    }
                    "total"
                        if call.arguments().args().is_empty()
                            && call.arguments().keywords().is_empty() =>
                    {
                        return Ok(Expr {
                            ty: Type::Int,
                            kind: ExprKind::Builtin(Builtin::CounterTotal, vec![receiver]),
                        });
                    }
                    _ => {}
                }
            }
            if member_name == "update"
                && let Some((key, value)) = self.types.mapping(receiver.ty)
            {
                return self.dict_update(call, receiver, key, value);
            }
            if member_name == "reverse" && self.types.element(receiver.ty).is_some() {
                return self.sequence_reverse(stdlib::ReverseSequence::List, Some(receiver), call);
            }
            if member_name == "sort" && self.types.element(receiver.ty).is_some() {
                return self.list_sort(receiver, call);
            }
            if member_name == "union"
                && let Some(key) = self.types.set_element(receiver.ty)
            {
                let Some([arg]) = call.arguments().args().as_array() else {
                    return Err(self.unsupported_builtin("set.union", &call));
                };
                if !call.arguments().keywords().is_empty() || arg.is_starred_expr() {
                    return Err(self.unsupported_builtin("set.union", &call));
                }
                let (other, other_key) = self.union_operand(arg)?;
                if other_key != Some(key) {
                    return Err(self.unsupported_builtin("set.union", &call));
                }
                return Ok(Expr {
                    ty: receiver.ty,
                    kind: ExprKind::Builtin(Builtin::KeyUnion, vec![receiver, other]),
                });
            }
            if matches!(
                receiver.ty,
                Type::Context | Type::ContextVar(_) | Type::ContextToken(_)
            ) {
                return self.context_method(receiver, member_name, call);
            }
            if self.types.is_io_union(receiver.ty) {
                let name = member_name;
                if name == "write"
                    && let Some([data]) = call.arguments().args().as_array()
                    && call.arguments().keywords().is_empty()
                    && !data.is_starred_expr()
                {
                    let data = self.expr(data)?;
                    return self.io_write(receiver, data, call);
                }
                let size = match (name, call.arguments().args()) {
                    ("read", items0)
                        if let Some([arg]) = items0.as_array()
                            && call.arguments().keywords().is_empty()
                            && !arg.is_starred_expr() =>
                    {
                        Some(self.expr_expected(arg, Type::Int)?)
                    }
                    _ => None,
                };
                if !matches!(name, "closed" | "encoding" | "errors")
                    && (call.arguments().is_empty() || size.is_some())
                    && let Some(value) = self.io_operation(receiver, name, size)
                {
                    return Ok(value);
                }
                return Err(error(
                    self.source,
                    &call,
                    "narrow IO[Any] to a supported text or binary stream before this operation",
                ));
            }
            if receiver.ty == Type::TextOutput {
                return self.text_output_method(receiver, attribute, call);
            }
            if matches!(
                receiver.ty,
                Type::TextIO | Type::TextWrapper | Type::StringIO
            ) && member_name == "readlines"
            {
                return self.text_readlines(receiver, call);
            }
            if matches!(
                receiver.ty,
                Type::TextIO | Type::TextWrapper | Type::BinaryIO | Type::BytesIO
            ) && let Some(value) = self.stream_method(&receiver, member_name, call)?
            {
                return Ok(value);
            }
            if receiver.ty == Type::StringIO
                && matches!(
                    member_name,
                    "getvalue" | "read" | "readline" | "seek" | "tell" | "truncate"
                )
            {
                return self.string_io_method(receiver, member_name, call);
            }
            if member_name == "fromkeys" && self.types.mapping(receiver.ty).is_some() {
                return self.dict_fromkeys(call, None, Some(receiver));
            }
            if receiver.ty == Type::BinaryIO && member_name == "writelines" {
                return Err(self.unsupported_builtin("binary writelines", &call));
            }
            if member_name == "__getitem__"
                && let Some((key, value)) = self.types.mapping(receiver.ty)
                && receiver.ty == self.types.dict(key, value)
            {
                if let Some([index]) = call.arguments().args().as_array()
                    && call.arguments().keywords().is_empty()
                {
                    return self.dict_subscript(receiver, index, key, value);
                }
                let mut scope = calls::ArgumentScope::default();
                scope.hold(self, receiver);
                let error = self.one_positional_error(call, "dict.__getitem__", "key", value)?;
                return Ok(scope.finish(error));
            }
            self.reject_builtin_keywords(call)?;
            if receiver.ty == Type::StringIO
                && let Some(value) = self.string_io_protocol(&receiver, member_name, call)?
            {
                return Ok(value);
            }
            if matches!(
                receiver.ty,
                Type::TextIO | Type::TextWrapper | Type::StringIO | Type::BinaryIO | Type::BytesIO
            ) {
                let binary = matches!(receiver.ty, Type::BinaryIO | Type::BytesIO);
                let data_type = if binary { Type::Bytes } else { Type::Str };
                if binary
                    && member_name == "seek"
                    && let Some(([offset], rest)) = call.arguments().args().split_first_chunk()
                    && rest.len() <= 1
                {
                    let offset = self.expr_expected(offset, Type::Int)?;
                    let whence = match rest {
                        items0 if let Some([whence]) = items0.as_array() => {
                            self.expr_expected(whence, Type::Int)?
                        }
                        _ => Expr::integer(0),
                    };
                    return Ok(Expr {
                        ty: Type::Int,
                        kind: ExprKind::Builtin(
                            Builtin::BinarySeek,
                            vec![receiver, offset, whence],
                        ),
                    });
                }
                // BytesIO has no raw device to refill, so read1 uses its ordinary memory read.
                let method = match (receiver.ty, member_name) {
                    (Type::BytesIO, "read1") => "read",
                    (_, method) => method,
                };
                let (builtin, ty) = match (method, call.arguments().args().len()) {
                    ("getbuffer", _) if receiver.ty == Type::BytesIO => {
                        return Err(self.unsupported_builtin("BytesIO.getbuffer", &call));
                    }
                    ("readinto", _) if binary => {
                        return Err(self.unsupported_builtin("binary readinto", &call));
                    }
                    ("read", 0) => (
                        if binary {
                            Builtin::BinaryRead
                        } else {
                            Builtin::TextRead
                        },
                        data_type,
                    ),
                    ("read", 1) if binary => (Builtin::BinaryReadSize, Type::Bytes),
                    ("read", 1) => (Builtin::TextReadSize, Type::Str),
                    ("tell", 0) if binary => (Builtin::BinaryTell, Type::Int),
                    ("getvalue", 0) if binary => (Builtin::BytesIoValue, Type::Bytes),
                    ("readline", 0) => (Builtin::FileReadline, data_type),
                    ("writelines", 1) if !binary => {
                        return self.text_writelines(receiver, call.arguments().args().at(0));
                    }
                    ("write", 1) => (
                        if binary {
                            Builtin::BinaryWrite
                        } else {
                            Builtin::TextWrite
                        },
                        Type::Int,
                    ),
                    ("flush", 0) => (Builtin::TextFlush, Type::None),
                    ("close", 0) => (Builtin::TextClose, Type::None),
                    ("fileno", 0) => (Builtin::FileFileno, Type::Int),
                    _ => {
                        return Err(error(
                            self.source,
                            &call,
                            &format!(
                                "{}: {}",
                                attribute.attr(),
                                "supported file methods are read([size]), readline(), text readlines([hint]), write(data), text writelines(lines), flush(), and close()"
                            ),
                        ));
                    }
                };
                let mut args = vec![receiver];
                if let Some(value) = call.arguments().args().first() {
                    let parameter =
                        if matches!(builtin, Builtin::BinaryReadSize | Builtin::TextReadSize) {
                            Type::Int
                        } else {
                            data_type
                        };
                    if matches!(builtin, Builtin::BinaryWrite) {
                        let data = self.expr(value)?;
                        args.push(if self.types.byte_buffer(data.ty) {
                            self.buffer_snapshot(data)
                        } else {
                            self.coerce(data, parameter, &value)?
                        });
                    } else {
                        args.push(self.expr_expected(value, parameter)?);
                    }
                }
                return Ok(Expr {
                    ty,
                    kind: ExprKind::Builtin(builtin, args),
                });
            }
            if (receiver.ty == Type::Bytes || self.types.is_text_bytes_union(receiver.ty))
                && matches!(member_name, "startswith" | "endswith")
                && call.arguments().keywords().is_empty()
                && let Some([arg]) = call.arguments().args().as_array()
            {
                let affix = self.expr(arg)?;
                if self.types.is_text_bytes_union(receiver.ty)
                    || self.types.is_text_bytes_union(affix.ty)
                {
                    return self.union_affix(receiver, affix, member_name, &arg);
                }
                let affix = self.coerce(affix, Type::Bytes, &arg)?;
                return Ok(Expr {
                    ty: Type::Bool,
                    kind: ExprKind::Builtin(
                        Builtin::BytesAffix {
                            suffix: member_name == "endswith",
                        },
                        vec![receiver, affix],
                    ),
                });
            }
            if receiver.ty == Type::Bytes && member_name == "hex" && call.arguments().is_empty() {
                return Ok(Expr {
                    ty: Type::Str,
                    kind: ExprKind::Builtin(Builtin::BytesHex, vec![receiver]),
                });
            }
            if let Type::WeakKeyDict(id) = receiver.ty {
                if member_name != "get"
                    || call.arguments().args().len() != 1
                    || !call.arguments().keywords().is_empty()
                {
                    return Err(error(
                        self.source,
                        &call,
                        "expected WeakKeyDictionary.get(key)",
                    ));
                }
                let key = self.weak_dictionary_key(call.arguments().args().at(0))?;
                if key.ty == Type::Int {
                    return Ok(Self::weak_int_error(vec![receiver, key]));
                }
                let value = self.types.weak_value(id).ok_or_else(|| {
                    error(
                        self.source,
                        &call,
                        "weak dictionary value type needs a prior store",
                    )
                })?;
                return self.weak_operation(receiver, key, None, self.types.optional(value), &call);
            }
            if let Some((key_type, value_type)) = self.types.mapping(receiver.ty) {
                if member_name == "popitem" {
                    return self.dict_popitem(call, receiver, call.arguments().args());
                }
                if member_name == "copy" {
                    if !call.arguments().is_empty() {
                        return Err(error(self.source, &call, "dict.copy() takes no arguments"));
                    }
                    return Ok(Expr {
                        ty: receiver.ty,
                        kind: ExprKind::Builtin(Builtin::DictCopy, vec![receiver]),
                    });
                }
                if member_name == "setdefault" {
                    return self.dict_setdefault(call, receiver, call.arguments().args());
                }
                if member_name == "clear"
                    && call.arguments().args().is_empty()
                    && call.arguments().keywords().is_empty()
                {
                    return Ok(Expr {
                        ty: Type::None,
                        kind: ExprKind::Builtin(Builtin::DictClear, vec![receiver]),
                    });
                }
                if member_name == "keys"
                    && call.arguments().args().is_empty()
                    && let Some(view) = key_view
                {
                    *view = true;
                    return Ok(receiver);
                }
                if matches!(member_name, "keys" | "values" | "items") && call.arguments().is_empty()
                {
                    return Err(self.unsupported_builtin("dictionary view", &call));
                }
                let pop = member_name == "pop";
                if (!pop && member_name != "get")
                    || !(1..=2).contains(&call.arguments().args().len())
                {
                    return Err(error(
                        self.source,
                        &call,
                        "supported dictionary methods are clear(), copy(), update(), get(key[, default]), pop(key[, default]), popitem() on plain dictionaries, loop-head items(), and keys() in a key union",
                    ));
                }
                let integer = (!pop && matches!(key_type, Type::IntEnum(_))).then_some(Type::Int);
                let key =
                    self.expr_expected_or(call.arguments().args().at(0), key_type, integer)?;
                if !pop
                    && call.arguments().args().len() == 1
                    && let Some(capture) = self.projected_group(&receiver, &key)
                {
                    return Ok(capture);
                }
                let mut args = vec![receiver, key];
                let optional = self.types.optional(value_type);
                let optional_lookup = || {
                    if pop {
                        Builtin::DictTryPop(value_type)
                    } else {
                        Builtin::DictTryGet(value_type)
                    }
                };
                let with_default = || {
                    if pop {
                        Builtin::DictPop
                    } else {
                        Builtin::DictGetDefault
                    }
                };
                let (builtin, ty) = if let Some(default) = call.arguments().args().get(1) {
                    let default = self.expr_expected(default, optional)?;
                    if optional == value_type {
                        args.push(default);
                        (with_default(), value_type)
                    } else if let ExprKind::Present(default) = default.kind {
                        args.push(*default);
                        (with_default(), value_type)
                    } else {
                        args.push(default);
                        (optional_lookup(), optional)
                    }
                } else if pop {
                    (Builtin::DictPop, value_type)
                } else {
                    (optional_lookup(), optional)
                };
                let value = Expr {
                    ty,
                    kind: ExprKind::Builtin(builtin, args),
                };
                if self.graph.keyword_bounds.missing_lookup(self.module, call) {
                    // Keep the lookup, its default and all receiver effects.
                    // The only missing-key result admitted here is None.
                    return Ok(Expr::scope(
                        vec![Statement::Expr(value)],
                        Expr::none(),
                        vec![],
                    ));
                }
                return Ok(value);
            }
            if matches!(member_name, "issubset" | "issuperset" | "isdisjoint")
                && matches!(
                    receiver.ty,
                    Type::Set(_) | Type::FrozenStrings | Type::FrozenInts
                )
                && call.arguments().args().len() == 1
                && call.arguments().keywords().is_empty()
                && !calls::starred(call)
            {
                return self.set_relation(receiver, member_name, call.arguments().args().at(0));
            }
            if let Some(method) = self.unsupported_set_method(attribute, Some(receiver.ty)) {
                return Err(self.unsupported_builtin(method, &call));
            }
            if let Some(element) = self.types.set_element(receiver.ty) {
                if member_name == "clear"
                    && call.arguments().args().is_empty()
                    && call.arguments().keywords().is_empty()
                {
                    return Ok(Expr {
                        ty: Type::None,
                        kind: ExprKind::Builtin(Builtin::SetClear, vec![receiver]),
                    });
                }
                let builtin = match member_name {
                    "intersection"
                        if call.arguments().args().len() == 1
                            && call.arguments().keywords().is_empty() =>
                    {
                        return self.intersect_set(
                            receiver,
                            call.arguments().args().at(0),
                            element,
                        );
                    }
                    "add" if call.arguments().args().len() == 1 => Builtin::SetAdd,
                    "discard" if call.arguments().args().len() == 1 => Builtin::SetDiscard,
                    "update"
                        if call.arguments().args().len() == 1
                            && call.arguments().keywords().is_empty() =>
                    {
                        Builtin::SetUpdate
                    }
                    _ => {
                        return Err(error(
                            self.source,
                            &call,
                            &format!(
                                "{}: {}",
                                attribute.attr(),
                                "supported set methods are add(value), clear(), discard(value), update(other_set) and intersection(iterable)"
                            ),
                        ));
                    }
                };
                let stopped = self.terminating_operand(&receiver);
                let arg = &call.arguments().args().at(0);
                let value = if !stopped
                    && matches!(builtin, Builtin::SetAdd)
                    && let Some(owner) = self.inferred_storage(&receiver)
                {
                    self.inserted_operand(&owner, false, *arg, element)?
                } else {
                    self.expr_in_context(
                        *arg,
                        if matches!(builtin, Builtin::SetUpdate) {
                            receiver.ty
                        } else {
                            element
                        },
                        |_, _| stopped,
                        Self::coerce_expression,
                        self.value_declaration(&receiver),
                    )?
                };
                if stopped {
                    // The operand was checked, but the method never consumes it.
                    return Ok(calls::ArgumentScope::stopped(
                        self,
                        Vec::new(),
                        receiver,
                        Type::None,
                    ));
                }
                return Ok(Expr {
                    ty: Type::None,
                    kind: ExprKind::Builtin(builtin, vec![receiver, value]),
                });
            }
            if receiver.ty == Type::ObjectValue
                && matches!(
                    member_name,
                    "read" | "write" | "seek" | "tell" | "close" | "getvalue"
                )
            {
                return Err(error(
                    self.source,
                    &call,
                    "stream methods on an object value require an isinstance guard for io.BytesIO or io.StringIO",
                ));
            }
            let Some(element) = self.types.element(receiver.ty) else {
                if self
                    .graph
                    .session
                    .missing_literal_attribute(self.module, attribute)
                {
                    return Err(self.unsupported_call(call));
                }
                if member_name == "__repr__"
                    && self.unshadowed_builtin(base_expr, "object")
                    && self.graph.session.is_known_class(
                        self.module,
                        base_expr,
                        ty_python_semantic::types::KnownClass::Object,
                    )
                    && fixed_positional_arguments(call)
                    && let Some([arg]) = call.arguments().args().as_array()
                {
                    let value = self.expr(arg)?;
                    let base_repr = |value| Expr {
                        ty: Type::Str,
                        kind: ExprKind::Builtin(Builtin::BaseObjectRepr, vec![value]),
                    };
                    if matches!(value.ty, Type::Str | Type::StrLiteral(_) | Type::Bytes) {
                        return Ok(base_repr(Self::string_value(value)));
                    }
                    if self.types.is_text_bytes_union(value.ty)
                        && let Some((slot, test, text, bytes)) =
                            self.protocol_alternatives(value.ty)
                    {
                        let rendered = Expr {
                            ty: Type::Str,
                            kind: ExprKind::Conditional(
                                Box::new(test),
                                Box::new(base_repr(text)),
                                Box::new(base_repr(bytes)),
                            ),
                        };
                        return Ok(Expr::scope(
                            vec![Statement::Assign(slot, value)],
                            rendered,
                            vec![slot],
                        ));
                    }
                    return Err(self.unsupported_builtin("object.__repr__", &call));
                }
                return Err(self.unsupported_call(call));
            };
            let append = if self.joined_lines.writes_buffer(call.range()) {
                Builtin::JoinBufferAppend
            } else {
                Builtin::Append
            };
            let declaration = self.value_declaration(&receiver);
            if member_name == "extend" && call.arguments().args().len() == 1 {
                return self
                    .extend_list(
                        receiver,
                        call.arguments().args().at(0),
                        Some((attribute, call)),
                        append,
                    )
                    .map_err(|e| e.expected_from(declaration, call.range()));
            }
            let mut args = Vec::new();
            let (builtin, ty) = match member_name {
                "append" | "insert" => {
                    let (operation, arg) = match (member_name, call.arguments().args()) {
                        ("append", items0) if let Some([arg]) = items0.as_array() => (append, arg),
                        ("insert", items0) if let Some([index, arg]) = items0.as_array() => {
                            args.push(self.expr_expected(index, Type::Int)?);
                            (Builtin::ListInsert, arg)
                        }
                        _ => {
                            return Err(error(
                                self.source,
                                &call,
                                "expected append(value) or insert(index, value)",
                            ));
                        }
                    };
                    let coerce_item = Self::coerce_expression;
                    let value = if let Some(ValueSource::InferredListReturn(function)) = self.value_source(&receiver)
                        && let Some(inference) = self.inference
                        && element != Type::ObjectValue
                        && self.graph.session.unreachable_range(self.module, call.range())
                            != Some(ty_python_semantic::types::ide_support::UnreachableKind::Unconditional)
                    {
                        let value = self.expr_expected_if(arg, element, |checker, actual| {
                            actual != element && checker.object_value_supported(element)
                                && checker.object_value_supported(actual)
                        })?;
                        if value.ty != element {
                            inference.demand_list_return(function, receiver.ty, self.types.list(Type::ObjectValue), None);
                        }
                        coerce_item(self, value, element, arg)?
                    } else if let Some(ValueSource::InferredListParameter { function, index }) =
                        self.value_source(&receiver)
                        && let Some(inference) = self.inference
                        && element != Type::ObjectValue
                        && self.graph.session.unreachable_range(self.module, call.range())
                            != Some(ty_python_semantic::types::ide_support::UnreachableKind::Unconditional)
                    {
                        let value = self.expr_expected_if(arg, element, |checker, actual| {
                            actual != element
                                && checker.object_value_supported(element)
                                && checker.object_value_supported(actual)
                        })?;
                        if value.ty != element {
                            // A conditional append or an item inferred from another
                            // caller cannot constrain every incoming list.
                            let item = (arg.is_literal_expr()
                                && self.graph.session.operand_types(self.module)
                                    .unconditional_parameter(base_expr).is_some())
                                .then_some(value.ty);
                            inference.demand_list_write(function, index, receiver.ty, item, self.types);
                        }
                        coerce_item(self, value, element, arg)?
                    } else if let ExprKind::Local(slot) = receiver.kind
                        && let Some(&site) = self.document_list_sites.get(&slot)
                        && let Some(inference) = self.inference
                        && element != documents::LIST
                    {
                        let value =
                            self.expr_expected_if(arg, element, |_, ty| ty == documents::LIST)?;
                        if value.ty == documents::LIST
                            && self
                                .types
                                .record_document_lists(self.module, site, self.class)
                        {
                            inference.layout_changed();
                        }
                        self.coerce(value, element, &arg)?
                    } else if let Some(owner) = self.inferred_storage(&receiver)
                    {
                        self.inserted_operand(&owner, false, arg, element)?
                    } else {
                        match self.expr_in_context(arg, element, |_, _| false, coerce_item, declaration) {
                            Err(Failure::Diagnostic(report))
                                if report.exact_operand() == Some(arg.range())
                                    && self.graph.session.unreachable_range(self.module, call.range()) == Some(ty_python_semantic::types::ide_support::UnreachableKind::Unconditional) =>
                            {
                                let declared_here = declaration.is_some_and(|owner| {
                                    owner.module == self.module && report.operand_declaration() == Some(owner)
                                });
                                let inferred_parameter = matches!(self.value_source(&receiver), Some(ValueSource::InferredListParameter { .. }));
                                if !declared_here && !inferred_parameter {
                                    return Err(Failure::Diagnostic(report));
                                }
                                // No fixed store can run. The caller still checks its remaining
                                // operands with append's ordinary None result.
                                return Ok(Expr::none());
                            }
                            result => result?,
                        }
                    };
                    args.push(value);
                    (operation, Type::None)
                }
                "copy" => {
                    if !call.arguments().is_empty() {
                        return Err(error(self.source, &call, "list.copy() takes no arguments"));
                    }
                    return Ok(self.list_snapshot(receiver));
                }
                "pop"
                    if call.arguments().args().is_empty()
                        && call.arguments().keywords().is_empty() =>
                {
                    (Builtin::Pop, element)
                }
                "pop"
                    if call.arguments().args().len() == 1
                        && call.arguments().keywords().is_empty() =>
                {
                    self.keep_module_list_layout(&receiver);
                    args.push(self.integer_index(call.arguments().args().at(0))?);
                    (Builtin::ListRemoveIndex { delete: false }, element)
                }
                "clear" if call.arguments().args().is_empty() => (Builtin::ListClear, Type::None),
                "index" => return self.list_index(receiver, element, call),
                "remove" if element == Type::Str && call.arguments().args().len() == 1 => {
                    args.push(self.expr_expected(call.arguments().args().at(0), Type::Str)?);
                    (Builtin::StrListRemove, Type::None)
                }
                _ => {
                    return Err(error(
                        self.source,
                        &call,
                        &format!(
                            "{}: {}",
                            attribute.attr(),
                            "supported list methods are append(value), insert(index, value), extend(iterable), copy(), pop([index]), and clear()"
                        ),
                    ));
                }
            };

            args.insert(0, receiver);
            let value = Expr {
                ty,
                kind: ExprKind::Builtin(builtin, args),
            };
            // Only the joined-lines rewrite substitutes a private buffer for the list.

            return Ok(value);
        }
        let ast::ExprKind::Name(name) = callee.classify() else {
            return Err(error(
                self.source,
                &call,
                "only statically bound direct calls are supported",
            ));
        };
        let name = name.id();
        if !crate::analysis::is_builtin_name(name) {
            return Err(self.unsupported_call(call));
        }
        self.require_builtin(callee, name)?;
        self.named_builtin_call(call, name)
    }

    /// Dispatch after resolving a bare name or an explicit import from builtins.
    fn named_builtin_call(&mut self, call: ast::ExprCall<'_>, name: &str) -> Result<Expr, String> {
        if name == "print"
            && let Some([field]) = call.arguments().keywords().as_array()
            && (field.arg().as_deref() == Some("end")
                || (field.arg().as_deref() == Some("file")
                    && self.resolve(field.value()) == Some(Binding::Intrinsic(Intrinsic::Stderr))))
        {
            let mut values = Vec::new();
            for arg in call.arguments().args() {
                let mut value = self.evaluated_argument(arg)?;
                if self.printed_path(value.ty) {
                    value = self.checked_string(value, call)?;
                }
                if !matches!(
                    value.ty,
                    Type::Str
                        | Type::StrLiteral(_)
                        | Type::Bytes
                        | Type::Int
                        | Type::Bool
                        | Type::Float
                        | Type::None
                ) {
                    return Err(error(
                        self.source,
                        &arg,
                        "print with end= or file=sys.stderr requires concrete scalar arguments",
                    ));
                }
                values.push(value);
            }
            let builtin = if field.arg().as_deref() == Some("end") {
                values.push(self.expr_expected(field.value(), Type::Str)?);
                Builtin::PrintEnd
            } else {
                Builtin::StderrLine
            };
            return Ok(Expr {
                ty: Type::None,
                kind: ExprKind::Builtin(builtin, values),
            });
        }
        // Passing stderr as a positional value displays the open text stream.
        if matches!(name, "print" | "repr" | "str")
            && call.arguments().keywords().is_empty()
            && call
                .arguments()
                .args()
                .iter()
                .any(|arg| self.resolve(arg) == Some(Binding::Intrinsic(Intrinsic::Stderr)))
            && (name == "print" || call.arguments().args().len() == 1)
        {
            let mut pieces = Vec::new();
            for arg in call.arguments().args() {
                if !pieces.is_empty() {
                    pieces.push(unpacking::string(" "));
                }
                pieces.push(
                    if self.resolve(arg) == Some(Binding::Intrinsic(Intrinsic::Stderr)) {
                        unpacking::concat(
                            unpacking::concat(
                                unpacking::string(
                                    "<_io.TextIOWrapper name='<stderr>' mode='w' encoding='",
                                ),
                                Expr {
                                    ty: Type::Str,
                                    kind: ExprKind::Builtin(
                                        Builtin::SysStreamText {
                                            descriptor: 2,
                                            errors: false,
                                        },
                                        vec![],
                                    ),
                                },
                            ),
                            unpacking::string("'>"),
                        )
                    } else {
                        self.expr_expected(arg, Type::Str)?
                    },
                );
            }
            let text = pieces.into_iter().reduce(unpacking::concat).unwrap();
            return Ok(if name == "print" {
                Expr {
                    ty: Type::None,
                    kind: ExprKind::Builtin(Builtin::Print, vec![text]),
                }
            } else {
                text
            });
        }
        if name == "print"
            && let Some([field]) = call.arguments().keywords().as_array()
            && field
                .arg()
                .as_ref()
                .is_some_and(|name| name.as_str() == "file")
            && call.arguments().args().len() <= 1
        {
            let text = match call.arguments().args().first() {
                Some(text) => self.expr_expected(text, Type::Str)?,
                None => unpacking::string(""),
            };
            let mut scope = calls::ArgumentScope::default();
            let text = scope.hold(self, text);
            let file = self.expr(field.value())?;
            if !matches!(file.ty, Type::TextIO | Type::TextWrapper | Type::StringIO) {
                return Err(
                    self.unsupported_builtin("print(file=...) requires a text stream", &field)
                );
            }
            let file = scope.hold(self, file);
            // print writes its argument and terminator separately.
            for value in [text, unpacking::string("\n")] {
                scope.body.push(Statement::Expr(Expr {
                    ty: Type::Int,
                    kind: ExprKind::Builtin(Builtin::TextWrite, vec![file.clone(), value]),
                }));
            }
            return Ok(scope.finish(Expr::none()));
        }
        if name == "tuple"
            && call.arguments().keywords().is_empty()
            && let Some([source]) = call.arguments().args().as_array()
            && (matches!(source.classify(), ast::ExprKind::Generator(_))
                || matches!(source.classify(), ast::ExprKind::Call(input) if self.bound_callback_pipeline(input).is_some()))
        {
            // map and filter are consumed here. Pull once, in order, and
            // let the tuple buffer own completed fields through exceptions.
            return self.collect_tuple([(source, Some(source))], None);
        }
        match name {
            "list" => return self.list_call(call, None),
            "sorted" => return self.sorted_call(call, None),
            "abs" => return self.abs_call(call),
            "pow" => return self.pow_call(call),
            "round" => return self.round_call(call),
            "next" => return self.next_cursor(call),
            "iter" if call.arguments().args().len() == 1 => return self.iter_cursor(call),
            "iter" if call.arguments().args().len() == 2 => return self.bytes_until(call),
            "sum" => return self.sum_call(call),
            "min" | "max" => return self.extremum_call(call, name == "min"),
            "any" | "all" => return self.quantifier_call(call, name == "all"),
            "map" | "filter" | "zip" | "reversed" | "enumerate" | "range" => {
                return Err(error(
                    self.source,
                    &call,
                    "iterator values require an immediate for, comprehension, list, tuple, sum, any, or all consumer",
                ));
            }
            _ => {}
        }
        if name == "ord" {
            return self.ordinal_call(call);
        }
        if name == "ascii" {
            return self.ascii_call(call);
        }
        let keywords = self.reject_builtin_keywords(call);
        if name == "bool" {
            keywords?;
            return match call.arguments().args() {
                items0 if let Some([]) = items0.as_array() => Ok(Expr::boolean(false)),
                items0 if let Some([value]) = items0.as_array() => {
                    self.condition_at(value, Some(call.into()))
                }
                _ => Err(error(
                    self.source,
                    &call,
                    "bool accepts zero or one positional argument",
                )),
            };
        }
        if name == "bytes" {
            keywords?;
            let value = match call.arguments().args() {
                items0
                    if let Some((text, ast::ExprKind::StringLiteral(encoding))) = items0
                        .as_array()
                        .map(|[node0, node1]| (node0, node1.classify()))
                        && is_utf8_codec(encoding.value().to_str()) =>
                {
                    let text = self.expr_expected(text, Type::Str)?;
                    return Ok(Expr {
                        ty: Type::Bytes,
                        kind: ExprKind::Builtin(Builtin::Encode, vec![text]),
                    });
                }
                items0 if let Some([]) = items0.as_array() => {
                    return Ok(Expr {
                        ty: Type::Bytes,
                        kind: ExprKind::Bytes(Vec::new()),
                    });
                }
                items0
                    if let Some(
                        [value @ (ast::ExprKind::List(_) | ast::ExprKind::ListComp(_))],
                    ) = items0
                        .as_array()
                        .map(|nodes| nodes.map(|node| node.classify())) =>
                {
                    self.expr_expected(value.view(), Type::ListInt)?
                }
                items0 if let Some([value]) = items0.as_array() => self.expr(value)?,
                _ => {
                    return Err(error(
                        self.source,
                        &call,
                        "bytes expects no arguments, a size, a byte sequence, or str with a literal UTF-8 encoding",
                    ));
                }
            };
            let value = if self.types.var_tuple_element(value.ty) == Some(Type::Int)
                || self
                    .types
                    .fields(value.ty)
                    .is_some_and(|fields| fields.iter().all(|&f| f == Type::Int))
            {
                let input = self.iteration_value(value, false, &call)?;
                self.collect_list(input, false, Some(Type::Int), &call)?
            } else {
                value
            };
            if !matches!(
                value.ty,
                Type::Int | Type::ListInt | Type::Bytes | Type::ByteArray
            ) {
                if value.ty == Type::Unrepresented {
                    return Err(self.unsupported_builtin(name, &call));
                }
                return Err(error(
                    self.source,
                    &call,
                    "bytes expects an int, bytes, bytearray, integer list, or integer tuple",
                ));
            }
            return Ok(Expr {
                ty: Type::Bytes,
                kind: ExprKind::Builtin(Builtin::Bytes, vec![value]),
            });
        }
        let tuple_dir = name == "dir"
            && call.arguments().keywords().is_empty()
            && call.arguments().args().len() == 1;
        if tuple_dir {
            let target = &call.arguments().args().at(0);
            if let Some(Binding::Module(id)) = self.resolve(*target)
                && let Some(names) = self.module_directory(id, call)
            {
                return Ok(names);
            }
            // Static tuple declarations are only usable as constructors.
            if self.unshadowed_builtin(*target, "tuple")
                || matches!(
                    self.namedtuple_factory(self.resolve(*target)),
                    Some((crate::types::TupleOrigin::Declaration(_), _))
                )
            {
                return Err(self.unsupported_builtin("dir", &call));
            }
        }
        let mut field_names = None;
        let mut args = Vec::with_capacity(call.arguments().args().len());
        for arg in call.arguments().args() {
            let value = match self.expr(arg) {
                Ok(value) => value,
                // Preserve this binder's original refusal on the live path.
                Err(failure) => return Err(keywords.err().unwrap_or(failure)),
            };
            if self.terminating_operand(&value)
                && (BUILTIN_FUNCTIONS.contains(&name)
                    || imre_ast::providers::BUILTIN_TYPES.contains(&name))
                && let Some(returns) = self
                    .graph
                    .session
                    .operand_types(self.module)
                    .stopped_call_result(call)
            {
                return Ok(calls::ArgumentScope::stopped(self, args, value, returns));
            }
            // A later default expression can rebind the selector local.
            if name == "getattr"
                && args.len() == 1
                && let Some(ValueSource::LiteralStrings(domain)) = self.value_source(&value)
            {
                field_names = Some(domain);
            }
            args.push(if name == "print" && self.printed_path(value.ty) {
                self.checked_string(value, call)?
            } else {
                value
            });
        }
        if name == "int"
            && args.len() == 1
            && let Some([base]) = call.arguments().keywords().as_array()
            && base.arg().as_deref() == Some("base")
        {
            args.push(self.expr(base.value())?);
        } else {
            keywords?;
        }
        if name == "str" && args.len() == 1 {
            return self.checked_string(args.into_iter().next().unwrap(), call);
        }
        if name == "str"
            && call.arguments().keywords().is_empty()
            && let [bytes, encoding] = args.as_slice()
            && bytes.ty == Type::Bytes
            && let ExprKind::Str(name) = &encoding.kind
            && let Some(builtin @ (Builtin::DecodeAscii | Builtin::DecodeLatin1)) =
                codecs::bytes_decoder(name)
        {
            // str(bytes, encoding) decodes the buffer even when bytes.decode is overridden.
            args.truncate(1);
            return Ok(Expr {
                ty: Type::Str,
                kind: ExprKind::Builtin(builtin, args),
            });
        }
        if tuple_dir && self.types.is_plain_or_declared_tuple(args[0].ty) {
            return Err(self.unsupported_builtin("dir", &call));
        }
        if let [operand] = args.as_slice()
            && name == "type"
            && let Some(class) = self.value_class(operand.clone())
        {
            return Ok(class);
        }
        if let [proxy] = args.as_slice()
            && matches!(proxy.ty, Type::WeakProxy(_))
            && let Some(value) = self.weak_proxy_builtin(name, proxy.clone())
        {
            return Ok(value);
        }
        if name == "tuple"
            && let [value] = args.as_slice()
            && let Some(tuple) = self.iterable_tuple(value, &call)?
        {
            return Ok(tuple);
        }
        if name == "tuple"
            && let [value] = args.as_slice()
            && let Some(fields) = self.types.library_tuple_fields(value.ty)
        {
            let mut scope = calls::ArgumentScope::default();
            let source = scope.hold(self, value.clone());
            let items = fields
                .iter()
                .enumerate()
                .map(|(i, &ty)| Expr {
                    ty,
                    kind: ExprKind::Field(Box::new(source.clone()), i),
                })
                .collect();
            return Ok(scope.finish(Expr {
                ty: self.types.tuple(fields),
                kind: ExprKind::Tuple(items),
            }));
        }
        if name == "callable"
            && let [value] = args.as_slice()
            && let Some(result) = value.ty.fixed_callable()
        {
            // Preserve effects and errors even when the type proves the result.
            return Ok(Expr::scope(
                vec![Statement::Expr(value.clone())],
                Expr::boolean(result),
                vec![],
            ));
        }
        if name == "callable"
            && let [value] = args.as_slice()
            && let Type::Class(class) = value.ty
            && self
                .classes
                .declarations
                .concrete_layouts(class)
                .all(|layout| {
                    let id = self.classes.declarations.definitions[layout].definition;
                    self.graph.modules[id.module].is_python_source()
                })
        {
            // Query the type's slot, even when the implementation itself
            // has no reachable calls. The operand is still evaluated once.
            return self.dispatch_record(class, value.clone(), &call, |checker, layout, _| {
                Ok(Expr::boolean(checker.classes.declares_call(layout)))
            });
        }
        if name == "callable"
            && let [value] = args.as_slice()
            && let Some(callback) = self.types.callable_arm(value.ty)
        {
            return Ok(Expr {
                ty: Type::Bool,
                kind: ExprKind::Builtin(
                    Builtin::IsInstance(vec![ir::InstanceType::Exact(callback)]),
                    args,
                ),
            });
        }
        if let [value] = args.as_slice()
            && let Type::Placeholder(kind) = value.ty
        {
            let result = match name {
                "type" if kind == ir::PlaceholderKind::Value => {
                    Some(partials::singleton(ir::PlaceholderKind::Class))
                }
                "type" => annotations::builtin_type("type"),
                "callable" => Some(Expr::boolean(kind == ir::PlaceholderKind::Class)),
                _ => None,
            };
            if let Some(result) = result {
                return Ok(partials::after(value.clone(), result));
            }
        }
        if args.len() == 1
            && matches!(args[0].ty, Type::Calendar(_))
            && matches!(name, "print" | "repr")
        {
            return Ok(calendar::format_builtin(name, args));
        }
        if let [value] = args.as_slice()
            && let Some(result) = self.patch_builtin(name, value)
        {
            return Ok(result);
        }
        if name == "hash" {
            let [value] = args.as_slice() else {
                return Err(error(self.source, &call, "hash requires one argument"));
            };
            if let Type::Class(class) = value.ty
                && self.classes.declarations.definitions[class]
                    .dataclass
                    .is_none()
                && (matches!(
                    self.classes.declarations.definitions[class]
                        .static_bindings
                        .get("__hash__"),
                    Some(crate::classes::ClassValue::DisabledHash)
                ) || self.custom_key(value.ty)
                    || self.classes.declarations.definitions[class]
                        .abstract_methods
                        .contains("__hash__"))
            {
                self.reject_builtin_keywords(call)?;
                return self.slot_hash(value.clone(), &call);
            }
            if let Type::Class(class) = value.ty
                && self.classes.declarations.definitions[class]
                    .dataclass
                    .is_some()
                && self.classes.declarations.definitions[class]
                    .concrete_methods
                    .contains("__hash__")
            {
                if self.classes.has_concrete_subclasses(class)
                    || !self.classes.declarations.definitions[class]
                        .bases
                        .is_empty()
                {
                    return Err(error(
                        self.source,
                        &call,
                        "an explicit dataclass hash requires an exact receiver",
                    ));
                }
                self.require_protocol(class, "__hash__", &call)?;
                return self.slot_hash(value.clone(), &call);
            }
            if matches!(value.ty, Type::CmpKey(..)) {
                return Ok(self.cmp_key_hash(value.clone()));
            }
            if value.ty == Type::Unrepresented {
                return Err(self.unsupported_builtin("hash", &call));
            }
            let args = match value.ty {
                Type::Class(id)
                    if self.classes.declarations.definitions[id].is_uuid(self.graph)
                        && self.types.immutable_key_field(value.ty) =>
                {
                    vec![self.integer_value(Expr {
                        ty: self.classes.fields[id][0],
                        kind: ExprKind::Field(Box::new(value.clone()), 0),
                    })]
                }
                ty if ty == Type::Bool || self.types.is_bool_or_int(ty) => {
                    vec![self.integer_value(value.clone())]
                }
                _ => args,
            };
            let builtin = match args[0].ty {
                Type::Int => Builtin::IntHash,
                ty if self.types.tuple_hash_projection(ty) => Builtin::HashTuple,
                Type::Deque(_) => {
                    return Ok(calls::type_error(
                        Type::Int,
                        args,
                        "unhashable type: 'collections.deque'".into(),
                    ));
                }
                Type::Str | Type::StrLiteral(_) => Builtin::HashStr,
                Type::Bytes => Builtin::HashBytes,
                Type::Class(id) if self.fraction_class(id) => {
                    let fields = &self.classes.declarations.definitions[id].fields;
                    let index = |name| fields.iter().position(|field| field.name == name).unwrap();
                    Builtin::FractionHash(index("_numerator"), index("_denominator"))
                }
                Type::Class(id)
                    if self.classes.declarations.definitions[id].toml_hash
                        || self.classes.declarations.definitions[id]
                            .dataclass
                            .is_some_and(|d| d.value_struct) =>
                {
                    Builtin::HashRecord
                }
                _ => {
                    return Err(error(
                        self.source,
                        &call,
                        &format!(
                            "hash requires a supported immutable key, got {}",
                            self.type_name(args[0].ty)
                        ),
                    ));
                }
            };
            return Ok(Expr {
                ty: Type::Int,
                kind: ExprKind::Builtin(builtin, args),
            });
        }
        if args.len() == 1
            && ((self.types.payload(args[0].ty) == Some(Type::Str) && name == "print")
                || (args[0].ty == Type::PathInfo && matches!(name, "repr" | "print")))
        {
            let text = if self.types.payload(args[0].ty) == Some(Type::Str) {
                self.optional_text(args.into_iter().next().unwrap(), call)?
            } else {
                paths::operation(ir::PathOperation::InfoRepr, Type::Str, args)
            };
            return Ok(if name != "print" {
                text
            } else {
                Expr {
                    ty: Type::None,
                    kind: ExprKind::Builtin(Builtin::Print, vec![text]),
                }
            });
        }
        if name == "int" && args.len() == 1 && matches!(args[0].ty, Type::Union(_)) {
            if self.types.is_bool_or_int(args[0].ty) {
                return Ok(self.integer_value(args.into_iter().next().unwrap()));
            }
            if let Some(value) = self.int_enum_union_value(args[0].clone()) {
                return Ok(value);
            }
        }
        if args.len() == 1 && matches!(args[0].ty, Type::IntEnum(_)) && name == "int" {
            return Ok(Self::enum_integer(args.into_iter().next().unwrap()));
        }
        if let [class] = args.as_slice()
            && class.ty == Type::BuiltinClass
            && name == "type"
        {
            return Ok(
                self.evaluated_receiver(Some(class.clone()), annotations::class_value("type"))
            );
        }
        if args.len() == 1
            && matches!(name, "repr" | "print" | "str")
            && (self.types.class_display(args[0].ty)
                || (name == "print" && matches!(args[0].ty, Type::Enum(_))))
        {
            let builtin = if !matches!(args[0].ty, Type::Enum(_)) {
                Builtin::Repr
            } else {
                Builtin::EnumString
            };
            let text = Expr {
                ty: Type::Str,
                kind: ExprKind::Builtin(builtin, args),
            };
            return Ok(if name != "print" {
                text
            } else {
                Expr {
                    ty: Type::None,
                    kind: ExprKind::Builtin(Builtin::Print, vec![text]),
                }
            });
        }
        if args.len() == 1
            && (matches!(args[0].ty, Type::StrEnum(_)) && matches!(name, "print" | "len")
                || matches!(args[0].ty, Type::IntEnum(_)) && name == "print")
        {
            let text = Expr {
                ty: Type::Str,
                kind: ExprKind::Builtin(Builtin::StrEnumValue, args),
            };
            return Ok(match name {
                "print" => Expr {
                    ty: Type::None,
                    kind: ExprKind::Builtin(Builtin::Print, vec![text]),
                },
                _ => Expr {
                    ty: Type::Int,
                    kind: ExprKind::Builtin(Builtin::Len, vec![text]),
                },
            });
        }
        if name == "frozenset"
            && let [value] = args.as_slice()
            && matches!(value.ty, Type::FrozenStrings | Type::FrozenInts)
        {
            return Ok(value.clone());
        }
        if name == "frozenset"
            && let [value] = args.as_slice()
        {
            // Tuple and set displays already carry their operands in source
            // order. Send them directly to the typed freezer. A tuple read
            // through a variable or call must still be evaluated only once.
            let display = match &value.kind {
                ExprKind::Set { element, values } => Some((*element, values)),
                ExprKind::Tuple(values) if self.types.is_plain_tuple(value.ty) => self
                    .types
                    .homogeneous_tuple_element(value.ty)
                    .map(|item| (item, values)),
                _ => None,
            };
            let source = if let Some((item @ (Type::Int | Type::Str), values)) = display
                && values.iter().all(|v| v.ty == item)
            {
                Some(Expr {
                    ty: self.types.list(item),
                    kind: ExprKind::List(values.clone()),
                })
            } else if matches!(self.types.element(value.ty), Some(Type::Int | Type::Str)) {
                Some(value.clone())
            } else if let Some(item @ (Type::Int | Type::Str)) = self
                .types
                .iteration_element(value.ty, false)
                .or_else(|| self.types.homogeneous_tuple_element(value.ty))
            {
                // Reuse the checked iteration protocol. In particular, text
                // yields Unicode scalars, bytes yield integers, and ordinary
                // mapping iteration visits keys. Evaluate the source once.
                let input = self.iteration_value(value.clone(), false, &call)?;
                Some(self.collect_list(input, false, Some(item), &call)?)
            } else {
                None
            };
            if let Some(source) = source {
                let (ty, op) = if source.ty == Type::ListInt {
                    (Type::FrozenInts, Builtin::FreezeInts)
                } else {
                    (Type::FrozenStrings, Builtin::FreezeStrings)
                };
                return Ok(Expr {
                    ty,
                    kind: ExprKind::Builtin(op, vec![source]),
                });
            }
        }
        if name == "divmod" && args.len() == 2 {
            if args.iter().any(|arg| arg.ty == Type::Float) {
                if args
                    .iter()
                    .all(|arg| matches!(arg.ty, Type::Float | Type::Int))
                {
                    return Ok(Expr {
                        ty: self.types.tuple(vec![Type::Float, Type::Float]),
                        kind: ExprKind::Builtin(Builtin::FloatDivmod, args),
                    });
                }
                return Err(self.unsupported_builtin("float divmod", &call));
            }
            if args
                .iter()
                .all(|arg| arg.ty == Type::Calendar(ir::CalendarType::Delta))
            {
                return Err(self.unsupported_builtin("timedelta divmod", &call));
            }
            let mut body = Vec::with_capacity(2);
            let mut slots = Vec::with_capacity(2);
            for arg in args {
                self.expect(Type::Int, arg.ty, &call)?;
                let slot = self.hidden(Type::Int);
                body.push(Statement::Assign(slot, arg));
                slots.push(slot);
            }
            let values = [Binary::FloorDivide, Binary::Modulo]
                .into_iter()
                .map(|op| Expr {
                    ty: Type::Int,
                    kind: ExprKind::Binary(
                        op,
                        Box::new(self.local(slots[0])),
                        Box::new(self.local(slots[1])),
                        None,
                    ),
                })
                .collect();
            let ty = self.types.tuple(vec![Type::Int, Type::Int]);
            return Ok(Expr {
                ty,
                kind: ExprKind::Scope {
                    body,
                    value: Box::new(Expr {
                        ty,
                        kind: ExprKind::Tuple(values),
                    }),
                    clear: slots,
                },
            });
        }
        if args.len() == 1 && args[0].ty == Type::ObjectValue {
            let op = match name {
                "repr" => Some((Type::Str, Builtin::ExceptionFieldRepr)),
                "len" => Some((Type::Int, Builtin::ExceptionFieldLen)),
                _ => None,
            };
            if let Some((ty, op)) = op {
                return Ok(Expr {
                    ty,
                    kind: ExprKind::Builtin(op, args),
                });
            }
        }
        if cfg!(unix)
            && let [value] = args.as_slice()
            && matches!(value.ty, Type::Popen(..) | Type::ActivePopen)
            && name == "repr"
        {
            return Err(self.unsupported_builtin("subprocess.Popen repr", &call));
        }
        if name == "repr"
            && args.len() == 1
            && matches!(
                args[0].ty,
                Type::Exception | Type::ImportException | Type::NamedException(_)
            )
        {
            return Ok(Expr {
                ty: Type::Str,
                kind: ExprKind::Builtin(Builtin::ExceptionRepr, args),
            });
        }
        if args.len() == 1 && args[0].ty == Type::LogRecord && matches!(name, "repr" | "print") {
            let text = logging_records::op(ir::LogRecordOperation::Repr, Type::Str, args);
            return Ok(if name == "print" {
                Expr {
                    ty: Type::None,
                    kind: ExprKind::Builtin(Builtin::Print, vec![text]),
                }
            } else {
                text
            });
        }
        if args.len() == 1
            && matches!(
                args[0].ty,
                Type::PlainObject | Type::StrDescriptor(_) | Type::Placeholder(_)
            )
            && matches!(name, "repr" | "print")
        {
            let rendered = Expr {
                ty: Type::Str,
                kind: ExprKind::Builtin(Builtin::Repr, args),
            };
            return Ok(if name == "print" {
                Expr {
                    ty: Type::None,
                    kind: ExprKind::Builtin(Builtin::Print, vec![rendered]),
                }
            } else {
                rendered
            });
        }
        if matches!(name, "hasattr" | "getattr" | "delattr")
            && let [receiver, key] = args.as_slice()
            && let ExprKind::Str(member) = &key.kind
            && let Some(list) = self.function_list(receiver.ty, member)
        {
            self.reject_builtin_keywords(call)?;
            let (op, ty) = match name {
                "hasattr" => (ir::TypingOperation::HasList, Type::Bool),
                "getattr" => (ir::TypingOperation::GetList, list),
                _ => (ir::TypingOperation::DeleteList, Type::None),
            };
            return Ok(Expr {
                ty,
                kind: ExprKind::Builtin(Builtin::Typing(op), args),
            });
        }
        if name == "hasattr"
            && let [receiver, key] = args.as_slice()
            && let ExprKind::Str(member) = &key.kind
            && let Some(result) = self.builtin_presence(receiver, member)
        {
            self.reject_builtin_keywords(call)?;
            return Ok(result);
        }
        if matches!(name, "getattr" | "setattr" | "delattr")
            && let Some(value) = self.late_attribute_builtin(name, &args, call)?
        {
            return Ok(value);
        }
        if name == "hasattr"
            && let [receiver, key] = args.as_slice()
            && let Type::Class(id) = receiver.ty
            && let ExprKind::Str(member) = &key.kind
            && self.classes.declarations.definitions[id]
                .pending_slots
                .contains(member.as_str())
            && let Some(slot) = self.setup_field(receiver.ty, member)
        {
            self.reject_builtin_keywords(call)?;
            return Ok(slot.present(self.types, receiver.clone()));
        }
        if matches!(name, "setattr" | "getattr" | "hasattr" | "delattr")
            && let Some(value) = self.typed_attribute_builtin(name, &args, call)?
        {
            return Ok(value);
        }
        if name == "hasattr"
            && let [receiver, key] = args.as_slice()
            && let Some(value) = self.stream_hasattr(receiver, key)
        {
            self.reject_builtin_keywords(call)?;
            return Ok(value);
        }
        if name == "hasattr"
            && let [receiver, key] = args.as_slice()
            && receiver.ty == Type::SysImplementation
        {
            self.reject_builtin_keywords(call)?;
            let key = self.coerce(key.clone(), Type::Str, &call.arguments().args().at(1))?;
            return Ok(self.implementation_hasattr(receiver.clone(), key));
        }
        if matches!(
            (name, args.len()),
            ("getattr", 2 | 3) | ("hasattr" | "delattr", 2) | ("setattr", 3)
        ) && matches!(args[0].ty, Type::Coroutine(_))
            && matches!(&args[1].kind, ExprKind::Str(member) if member == "cr_origin")
        {
            self.reject_builtin_keywords(call)?;
            return Err(self.unsupported_builtin("coroutine.cr_origin", &call));
        }
        if name == "getattr"
            && let [receiver, attribute] | [receiver, attribute, _] = args.as_slice()
            && let ExprKind::Str(member) = &attribute.kind
            && (calendar::unsupported_date_arithmetic(receiver.ty, member)
                || calendar::date_isoformat(receiver.ty, member)
                || (args.len() == 2 && calendar::unsupported_comparison(receiver.ty, member)))
        {
            return Err(self.unsupported_builtin("datetime instance member", &call));
        }
        if matches!(name, "getattr" | "hasattr" | "vars")
            && args.first().is_some_and(|arg| arg.ty == Type::NativeModule)
        {
            return self.errno_builtin(name, call, &args);
        }
        if name == "getattr"
            && matches!(args.len(), 2 | 3)
            && args[0].ty == Type::SourceModule
            && let ExprKind::Str(field) = &args[1].kind
            && let Some(value) = self.source_metadata(field, args.clone())
        {
            return Ok(value);
        }
        if let Some((op, ty)) = python_ast::reflection(name, &args, self.types) {
            self.reject_builtin_keywords(call)?;
            return Ok(python_ast::operation(op, ty, args));
        }
        if name == "repr" && args.len() == 1 && matches!(args[0].ty, Type::PythonAst(_)) {
            return Ok(python_ast::operation(
                imre_ast::python_ast::AstOp::Repr,
                Type::Str,
                args,
            ));
        }
        if name == "getattr"
            && let Some(value) = self.source_getattr(&args, call, field_names)?
        {
            return Ok(value);
        }
        if name == "getattr"
            && let Some(value) = self.stream_getattr(&args, call, field_names)?
        {
            return Ok(value);
        }
        if name == "getattr"
            && let Some(value) = self.finite_field_getattr(&args, call, field_names)?
        {
            return Ok(value);
        }
        if matches!(name, "vars" | "hasattr" | "getattr")
            && let Some(value) = self.record_namespace_builtin(name, &args, call)?
        {
            return Ok(value);
        }
        if name == "vars"
            && let [receiver] = args.as_slice()
            && let Type::SimpleNamespace(id) = receiver.ty
        {
            return Ok(namespaces::backing(receiver.clone(), id));
        }
        if name == "repr" && args.len() == 1 && matches!(args[0].ty, Type::Class(_)) {
            return self.record_repr(args.into_iter().next().unwrap(), &call);
        }
        if matches!(name, "print" | "repr")
            && let [value] = args.as_slice()
            && let Some(text) = self.structured_display(name, value, &call)?
        {
            return Ok(if name == "print" {
                Expr {
                    ty: Type::None,
                    kind: ExprKind::Builtin(Builtin::Print, vec![text]),
                }
            } else {
                text
            });
        }
        if name == "len"
            && let [value] = args.as_slice()
            && self.types.is_text_bytes_union(value.ty)
        {
            self.reject_builtin_keywords(call)?;
            return self.dispatch_builtin_argument(
                Builtin::Len,
                Type::Int,
                ir::CallArgs::positional(args),
                0,
                &call,
            );
        }
        if name == "len"
            && let [value] = args.as_slice()
            && self.mock_call_record(value.ty)
        {
            return Err(self.unsupported_builtin("unittest.mock call tuple", &call));
        }
        if name == "len"
            && let [value] = args.as_slice()
            && let Type::Class(class) = value.ty
            && (self.mapping_class(value.ty).is_some()
                || self.classes.methods[class].contains_key("__len__"))
        {
            return self.record_length(value.clone(), call);
        }
        if name == "len"
            && let (Some([source]), [set]) = (call.arguments().args().as_array(), args.as_slice())
            && let Some(length) = self.short_set_len(source, set)
        {
            return Ok(length);
        }
        let (builtin, ty) = match name {
            "format" => {
                self.reject_builtin_keywords(call)?;
                let operands: Vec<_> = args
                    .into_iter()
                    .map(|arg| match arg.ty {
                        Type::StrLiteral(_) => Self::string_value(arg),
                        _ => arg,
                    })
                    .collect();
                if !matches!(operands.as_slice(),
                    [value] | [value, Expr { ty: Type::Str, .. }] if value.ty.is_format_scalar())
                {
                    return Err(self.unsupported_builtin(name, &call));
                }
                // With no specification the scalar conversion itself
                // produces the string. The one-operand FormatField is a
                // string identity operation, not a general conversion.
                if operands.len() == 1 {
                    return self.literal_format_value(
                        operands.into_iter().next().unwrap(),
                        "",
                        call,
                    );
                }
                return Ok(Expr {
                    ty: Type::Str,
                    kind: ExprKind::Builtin(Builtin::FormatField(Default::default()), operands),
                });
            }
            "bin" | "oct" => {
                if args.len() != 1
                    || !matches!(args[0].ty, Type::Int | Type::Bool)
                    || !call.arguments().keywords().is_empty()
                {
                    return Err(self.unsupported_builtin(name, &call));
                }
                let spec = if name == "bin" { "#b" } else { "#o" };
                return self.literal_format_value(args.into_iter().next().unwrap(), spec, call);
            }
            "memoryview" => {
                let [
                    Expr {
                        ty: Type::FloatArray(width),
                        ..
                    },
                ] = args.as_slice()
                else {
                    return Err(error(
                        self.source,
                        &call,
                        "memoryview requires a writable native float array",
                    ));
                };
                (
                    Builtin::Numeric(ir::NumericOp::View),
                    Type::FloatView(*width),
                )
            }
            "bytearray" => {
                if !matches!(
                    args.as_slice(),
                    [] | [Expr {
                        ty: Type::Bytes,
                        ..
                    }]
                ) || !call.arguments().keywords().is_empty()
                {
                    return Err(self.unsupported_builtin("bytearray", &call));
                }
                (Builtin::ByteArrayNew, Type::ByteArray)
            }
            "input" if args.is_empty() => (Builtin::Input, Type::Str),
            "input" if args.len() == 1 => {
                return self.input_prompt(args.into_iter().next().unwrap(), call);
            }
            "chr" if args.len() == 1 && matches!(args[0].ty, Type::Int | Type::Bool) => {
                let value = args.into_iter().next().unwrap();
                let integer = if value.ty == Type::Int {
                    value
                } else {
                    Expr {
                        ty: Type::Int,
                        kind: ExprKind::Builtin(Builtin::Int(None), vec![value]),
                    }
                };
                return Ok(Expr {
                    ty: Type::Str,
                    kind: ExprKind::Builtin(Builtin::Chr, vec![integer]),
                });
            }
            "str" if args.is_empty() => {
                return Ok(Expr {
                    ty: Type::Str,
                    kind: ExprKind::Str(String::new()),
                });
            }
            "type"
                if let [operand] = args.as_slice()
                    && let Type::Class(class) = operand.ty =>
            {
                return self.dispatch_record(class, operand.clone(), &call, |checker, layout, _| {
                    Ok(checker.record_class_object(layout))
                });
            }
            "type"
                if let [value] = args.as_slice()
                    && self.has_plain_factory_metaclass(value.ty)
                    && fixed_positional_arguments(call) =>
            {
                return Ok(
                    self.evaluated_receiver(Some(value.clone()), annotations::class_value("type"))
                );
            }
            "type" if args.len() == 1 && args[0].ty == Type::Hash => {
                (Builtin::HashType, Type::BuiltinClass)
            }
            "type" | "id" if args.len() == 1 && self.types.is_url_split_result(args[0].ty) => {
                return Err(self.unsupported_builtin("urllib.parse.urlsplit result identity", &call));
            }
            "id" if args.len() == 1 && args[0].ty == Type::Float => {
                return Err(self.unsupported_builtin("float identity", &call));
            }
            "id" if args.len() == 1 && (matches!(args[0].ty, Type::Hash | Type::Cursor(_))
                    || matches!(args[0].ty, Type::Class(_)) && !self.types.is_value_struct(args[0].ty)
                    || self.types.stable_tuple_identity(args[0].ty)) => {
                (Builtin::PointerIdentity, Type::Int)
            }
            "id" if args.len() == 1
                && matches!(args[0].ty, Type::Popen(..) | Type::ActivePopen) =>
            {
                (
                    Builtin::process(ir::ProcessOperation::PopenIdentity),
                    Type::Int,
                )
            }
            "int" | "float"
                if args.len() == 1
                    && matches!(args[0].ty, Type::Union(_) | Type::Optional(_)) =>
            {
                let target = if name == "int" { Type::Int } else { Type::Float };
                return self.scalar_number(args.into_iter().next().unwrap(), target, call);
            }
            "int"
                if let [text, base] = args.as_slice()
                    && matches!(text.ty, Type::Str | Type::JsonRoot | Type::JsonValue)
                    && matches!(&base.kind, ExprKind::Int(n) if n == "16") =>
            {
                (
                    self.checked_builtin_call(Builtin::Int, call, &args),
                    Type::Int,
                )
            }
            "int"
                if args.len() == 1
                    && matches!(args[0].ty, Type::Int | Type::Float | Type::Bool | Type::Str | Type::Bytes) =>
            {
                (
                    self.checked_builtin_call(Builtin::Int, call, &args),
                    Type::Int,
                )
            }
            "float"
                if args.len() == 1
                    && matches!(args[0].ty, Type::Class(class) if self.decimal_class(class)) =>
            {
                return Err(self.unsupported_builtin("Decimal.__float__", &call));
            }
            "float" | "int" if let [receiver] = args.as_slice()
                && let Type::Class(id) = receiver.ty =>
            {
                let target = if name == "int" { Type::Int } else { Type::Float };
                return self.convert_record_number(id, args.into_iter().next().unwrap(), call, target);
            }
            "float" if args.is_empty() => {
                return Ok(Expr {
                    ty: Type::Float,
                    kind: ExprKind::Float(0.0),
                });
            }
            "float"
                if args.len() == 1
                    && matches!(
                        args[0].ty,
                        Type::Int | Type::Float | Type::Bool | Type::Str | Type::Bytes
                    ) =>
            {
                (
                    self.checked_builtin_call(Builtin::Float, call, &args),
                    Type::Float,
                )
            }
            "len"
                if let [arg] = args.as_slice()
                    && let Some(item) = self.types.collection_item(arg.ty) =>
            {
                let mut scope = calls::ArgumentScope::default();
                let source = scope.hold(self, args.pop().unwrap());
                return Ok(scope.finish(self.sequence_read(&source, item, None)));
            }
            "len"
                if let [value] = args.as_slice()
                    && let Some(op) = sys::native_len(value.ty) =>
            {
                (op, Type::Int)
            }
            "len"
                if let [value] = args.as_slice()
                    && let Some([arg]) = call.arguments().args().as_array()
                    && self
                        .types
                        .payload(value.ty)
                        .and_then(sys::native_len)
                        .is_some() =>
            {
                let help = match arg.classify() {
                    ast::ExprKind::Name(name) => {
                        format!("check `{} is not None` before calling `len()`", name.id())
                    }
                    _ => "check for `None` before calling `len()`".to_owned(),
                };
                let mut diagnostic = phase::diagnostic(
                    "`len()` cannot take `None`",
                    Annotation::primary(self.source.span(&arg))
                        .message(format!("this argument is `{}`", self.type_name(value.ty))),
                );
                diagnostic.help(help);
                return Err(Report::new(diagnostic)
                    .classified(Kind::UnsupportedRepresentation)
                    .into());
            }
            "print"
                if (args.len() == 1 || call.arguments().keywords().is_empty())
                    && args.iter().all(|arg| {
                        let scalar = |ty| {
                            matches!(
                                ty,
                                Type::Int
                                    | Type::Float
                                    | Type::Bool
                                    | Type::Str
                                    | Type::Bytes
                                    | Type::None
                            )
                        };
                        scalar(arg.ty)
                            || (args.len() > 1 && matches!(arg.ty, Type::BuiltinClass | Type::Enum(_) | Type::StrEnum(_) | Type::IntEnum(_)))
                            || self.types.text_enum_values(arg.ty)
                            || self.types.sequence_union_element(arg.ty).is_some_and(|item| self.types.text_enum_values(item))
                            || matches!(
                                arg.ty,
                                Type::ObjectValue
                                    | Type::JsonValue
                                    | Type::JsonRoot
                                    | Type::JsonObject
                                    | Type::CsvRow
                                    | Type::Exception
                                    | Type::NamedException(_)
                                    | Type::ImportException
                                    | Type::TimeoutExpired
                            )
                            || self.types.payload(arg.ty).is_some_and(|ty| {
                                scalar(ty) || matches!(ty, Type::StrLiteral(_) | Type::Exception)
                                    // Box the original nullable list after evaluating
                                    // the arguments. The positional writer can then
                                    // observe changes through an alias before repr.
                                    || self.types.element(ty).is_some_and(scalar)
                            })
                            || (args.len() > 1 && matches!(arg.ty, Type::Class(class) if self.boxed_dataclass(class)))
                            || (args.len() > 1 && self.types.element(arg.ty).is_some_and(|element| {
                                scalar(element) || self.types.var_tuple_element(element).is_some_and(scalar)
                            }))
                            // The positional writer reads tuple fields from the record
                            // descriptor even when the width is known only at runtime.
                            || (args.len() > 1
                                && matches!(arg.ty, Type::VarTuple(_))
                                && (self.types.var_tuple_element(arg.ty) == Some(Type::BuiltinClass)
                                    || dataclass_values::can_format(arg.ty, self.types, self.classes)))
                            || (args.len() > 1
                                && (self.types.is_plain_tuple(arg.ty)
                                    || self.types.library_tuple_fields(arg.ty).is_some())
                                && self
                                    .types
                                    .fields(arg.ty)
                                    .is_some_and(|fields| fields.into_iter().all(|ty| {
                                        scalar(ty) || self.types.members(ty)
                                            .is_some_and(|arms| arms.into_iter().all(scalar))
                                    })))
                            || self
                                .types
                                .members(arg.ty)
                                .is_some_and(|members| members.into_iter().all(scalar))
                    }) =>
            {
                // Keep a record's identity and nullable payloads live until after
                // argument evaluation. A later argument may change an earlier one.
                args = args
                    .into_iter()
                    .map(|value| {
                        if matches!(value.ty, Type::Optional(_) | Type::Class(_)) {
                            self.coerce(value, Type::ObjectValue, &call)
                        } else {
                            Ok(value)
                        }
                    })
                    .collect::<Result<_, _>>()?;
                (Builtin::Print, Type::None)
            }
            // An isolated initializer cannot rely on the constructor to admit
            // its module. Keep the display request at the consuming operation.
            "print"
                if self.graph.modules[self.module].initializer_only
                    && args.iter().any(|arg| arg.ty == Type::ByteArray) =>
            {
                return Err(self.unsupported_builtin("printing a bytearray", &call));
            }
            "complex" if self.graph.command_startup.is_some() => {
                return Err(self.unsupported_builtin("complex constructor", &call));
            }
            "set" | "frozenset" => {
                return Err(self.unsupported_builtin(name, &call));
            }
            _ => return Err(self.unsupported_builtin(name, &call)),
        };
        let value = Expr {
            ty,
            kind: ExprKind::Builtin(builtin, args),
        };

        Ok(value)
    }

    /// Text uses UTF-8 and defaults to reading; explicit modes stay literal.
    fn open(&mut self, call: ast::ExprCall<'_>, gzip: bool) -> Result<Expr, String> {
        let args = &call.arguments();
        if gzip
            && let Some(ast::ExprKind::StringLiteral(mode)) = args
                .find_argument_value("mode", 1)
                .map(|node| node.classify())
            && matches!(
                mode.value().to_str(),
                "w" | "wb" | "wt" | "a" | "ab" | "at" | "x" | "xb" | "xt"
            )
        {
            return Err(self.unsupported_builtin("gzip.open", &call));
        }
        // Sealed file handles close on drop without running Python's warning machinery.
        if !gzip
            && self
                .graph
                .command_startup
                .as_ref()
                .is_some_and(|(flags, _)| flags.has_warning_options)
        {
            return Err(self.unsupported_builtin("open with startup warning filters", &call));
        }
        if !gzip && args.find_argument_value("opener", 7).is_some() {
            return Err(self.unsupported_builtin("open with opener", &call));
        }
        if gzip {
            let Some((path, ast::ExprKind::StringLiteral(mode))) = args
                .args()
                .as_array()
                .map(|[node0, node1]| (node0, node1.classify()))
            else {
                return Err(error(
                    self.source,
                    &call,
                    "gzip.open supports literal 'rb' or 'rt' mode",
                ));
            };
            check_string(mode, self.source)?;
            let path = self.path_argument(path)?;
            let ty = match mode.value().to_str() {
                "rt" => {
                    self.utf8_encoding(call)?;
                    Type::TextIO
                }
                "rb" => {
                    self.reject_builtin_keywords(call)?;
                    Type::BinaryIO
                }
                _ => {
                    return Err(error(
                        self.source,
                        &call,
                        "gzip.open supports literal 'rb' or 'rt' mode",
                    ));
                }
            };
            return Ok(Expr {
                ty,
                kind: ExprKind::Builtin(Builtin::GzipOpen, vec![path]),
            });
        }
        // A raw reader retains FileIO identity without reading ahead. A
        // raw write can be short, unlike the buffered transfer below.
        if let Some(size) = args.find_argument_value("buffering", 2) {
            if args.len() == 3
                && paths::has_open_arguments(*args)
                && let Some(path) = args.find_argument_value("file", 0)
                && let Some(ast::ExprKind::StringLiteral(mode)) = args
                    .find_argument_value("mode", 1)
                    .map(|node| node.classify())
                && matches!(mode.value().to_str(), "rb" | "br")
                && matches!(size.classify(), ast::ExprKind::NumberLiteral(size) if matches!(&size.value(), ast::Number::Int(n) if n.as_i64() == Some(0)))
            {
                let value = self.expr(path)?;
                if value.ty == Type::Str {
                    return Ok(Expr {
                        ty: Type::BinaryIO,
                        kind: ExprKind::Builtin(Builtin::BinaryOpen(4), vec![value]),
                    });
                }
            }
            return Err(self.unsupported_builtin("open with explicit buffering", &call));
        }
        self.buffered_open(call)
    }

    /// POSIX writers preserve LF. Readers distinguish universal newline
    /// translation, untranslated universal newlines, and LF-only input.
    fn text_newline(&self, value: ast::Expr<'_>, builtin: Builtin) -> Result<Builtin, String> {
        if !matches!(builtin, Builtin::TextOpen(_)) {
            return Err(error(
                self.source,
                &value,
                "binary open does not accept newline",
            ));
        }
        match value.classify() {
            ast::ExprKind::NoneLiteral(_) => Ok(builtin),
            ast::ExprKind::StringLiteral(s) if matches!(s.value().to_str(), "" | "\n") => {
                Ok(if matches!(builtin, Builtin::TextOpen(0)) {
                    Builtin::TextOpen(if s.value().to_str().is_empty() { 4 } else { 5 })
                } else {
                    builtin
                })
            }
            _ => Err(error(
                self.source,
                &value,
                "expected newline=None, '' or '\\n'",
            )),
        }
    }

    /// Validate an explicit encoding for native text I/O.
    fn utf8_encoding(&self, call: ast::ExprCall<'_>) -> Result<(), String> {
        let Some([encoding]) = call.arguments().keywords().as_array() else {
            return Err(error(
                self.source,
                &call,
                "text file I/O requires encoding='utf-8'",
            ));
        };
        // The sealed gzip ABI supplies its own encoding spelling.
        self.utf8_encoding_keyword(encoding, |name| name == "utf-8")
    }

    fn utf8_encoding_keyword(
        &self,
        encoding: ast::Keyword<'_>,
        accepts: fn(&str) -> bool,
    ) -> Result<(), String> {
        if encoding
            .arg()
            .as_ref()
            .is_none_or(|name| name.as_str() != "encoding")
        {
            return Err(error(
                self.source,
                &encoding,
                "text file I/O accepts only encoding='utf-8'",
            ));
        }
        if !self.literal_encoding_matches(encoding.value(), accepts)? {
            return Err(error(
                self.source,
                &encoding,
                "encoding must be the literal 'utf-8'",
            ));
        }
        Ok(())
    }

    fn literal_encoding_matches(
        &self,
        value: ast::Expr<'_>,
        accepts: fn(&str) -> bool,
    ) -> Result<bool, String> {
        let ast::ExprKind::StringLiteral(literal) = value.classify() else {
            return Ok(false);
        };
        check_string(literal, self.source)?;
        Ok(accepts(literal.value().to_str()))
    }
}

/// Returns the names initialized by a suite of literal assignments. Each RHS
/// is independent of local bindings in either arm, including assignment order.
fn literal_binding_names(suite: ast::Suite<'_>) -> Option<std::collections::HashSet<&str>> {
    suite
        .iter()
        .map(|stmt| {
            let ast::StmtKind::Assign(assign) = stmt.classify() else {
                return None;
            };
            let Some([ast::ExprKind::Name(name)]) = assign
                .targets()
                .as_array()
                .map(|nodes| nodes.map(|node| node.classify()))
            else {
                return None;
            };
            assign.value().is_literal_expr().then_some(name.id())
        })
        .collect()
}

pub(in crate::frontend) fn fixed_positional_arguments(call: ast::ExprCall<'_>) -> bool {
    call.arguments().keywords().is_empty()
        && fixed_arguments(call.arguments(), calls::has_unpacking(call))
}

pub(in crate::frontend) fn call_arguments<E>(
    call: ast::ExprCall<'_>,
    check: impl FnMut(ast::Expr<'_>) -> StdResult<Expr, E>,
) -> StdResult<Vec<Expr>, E> {
    imre_ast::argument_values(call.arguments())
        .map(check)
        .collect()
}
pub(in crate::frontend) fn slice_bounds(slice: ast::ExprSlice<'_>) -> [Option<ast::Expr<'_>>; 3] {
    [slice.lower(), slice.upper(), slice.step()]
}

/// A bare annotated target evaluates its receiver and key expressions without accessing
/// the final attribute or item. Each slice bound remains an ordinary expression.
pub(in crate::frontend) fn bare_target_operands(
    target: ast::Expr<'_>,
) -> Option<Vec<ast::Expr<'_>>> {
    fn key_operands<'a>(key: ast::Expr<'a>, inputs: &mut Vec<ast::Expr<'a>>) {
        match key.classify() {
            ast::ExprKind::Tuple(tuple) => {
                for item in tuple.elts() {
                    key_operands(item, inputs);
                }
            }
            ast::ExprKind::Slice(slice) => inputs.extend(slice_bounds(slice).into_iter().flatten()),
            value => inputs.push(value.view()),
        }
    }
    match target.classify() {
        ast::ExprKind::Attribute(field) => Some(vec![field.value()]),
        ast::ExprKind::Subscript(item) => {
            let mut inputs = vec![item.value()];
            key_operands(item.slice(), &mut inputs);
            Some(inputs)
        }
        _ => None,
    }
}
fn fixed_arguments(args: ast::Arguments<'_>, expanded: bool) -> bool {
    args.len() <= 64 && !expanded
}

#[cfg(test)]
mod tests {

    #[test]
    fn direct_annotation_errors_retain_the_original_source() {
        use super::{Classes, SourceGraph, Types};

        let graph = SourceGraph::single("def f(cls: type[print]):\n    pass\n").unwrap();
        let classes = Classes::collect(&graph).unwrap();
        let function = graph.modules[graph.entry]
            .parsed
            .syntax()
            .body()
            .at(0)
            .as_function_def_stmt()
            .unwrap();
        let parameter = function.parameters().iter_non_variadic().next().unwrap();
        let report = super::annotation_in_class(
            parameter.annotation().unwrap(),
            &graph,
            graph.entry,
            &classes,
            &Types::default(),
            None,
        )
        .unwrap_err()
        .to_string();
        let path = crate::modules::MEMORY_SOURCE_PATH;
        assert!(
            report.starts_with(&format!("{path}:1:17: Imre: ")),
            "{report}"
        );
    }

    #[test]
    fn list_copy_rejects_arguments() {
        for arguments in ["1", "extra=1"] {
            let source = format!("values = [1, 2]\nprint(values.copy({arguments}))\n");
            assert!(crate::compile(&source, &crate::CompileOptions::default()).is_err());
        }
    }

    #[test]
    fn checked_conversions_keep_their_operand_fault_sites() {
        use crate::ir::{Builtin, ExprKind, walk_expressions};
        use crate::modules::SourceGraph;

        let source = concat!(
            "def pick(text: str, index: int) -> int:\n",
            "    values = [text, 17]\n",
            "    return int(values[index])\n",
            "def field(text: str) -> int:\n",
            "    return int(text.split()[1])\n",
            "print(pick('1', 0), field('1 2'))\n",
        );
        let graph = SourceGraph::single(source).unwrap();
        let mut module = super::lower(&graph).unwrap();
        let mut sites = Vec::new();
        for f in &module.functions {
            walk_expressions(&f.body, &mut |value| {
                let (operation, site) = match &value.kind {
                    ExprKind::Builtin(Builtin::Int(Some(site)), _) => ("int", site),
                    ExprKind::Builtin(Builtin::ListGet(Some(site)), _) => ("index", site),
                    _ => return,
                };
                sites.push((site.line, operation, site.span));
            });
        }
        sites.sort();
        assert_eq!(
            sites,
            [
                (3, "index", Some([15, 21, 28])),
                (3, "int", None),
                (5, "index", Some([15, 27, 30])),
                (5, "int", None),
            ]
        );

        crate::split_fields::specialize(&mut module);
        let mut fused = Vec::new();
        for f in &module.functions {
            walk_expressions(&f.body, &mut |value| {
                if let ExprKind::Builtin(Builtin::SplitIntField(1, sites), _) = &value.kind {
                    let index = sites.index.as_ref().unwrap();
                    let conversion = sites.conversion.as_ref().unwrap();
                    fused.push((index.line, index.span, conversion.line, conversion.span));
                }
            });
        }
        assert_eq!(fused, [(5, Some([15, 27, 30]), 5, None)]);
    }

    #[test]
    fn unsupported_operations_keep_their_source_and_explain_a_rewrite() {
        for (source, site, reason, help) in [
            (
                "def run():\n    return eval('1')\nprint(run())",
                ":2:12:",
                "builtins.eval",
                "help: define the operations as Python functions",
            ),
            (
                "from builtins import exec as run\nrun('pass')",
                ":2:1:",
                "builtins.exec",
                "help: define the operations as Python functions",
            ),
            (
                "print(sum([True, False]))",
                ":1:7:",
                "sum requires integers",
                "Use a loop",
            ),
            ("xs = [1]\nxs += [2]", ":2:1:", "list +=", "extend"),
        ] {
            let error = crate::check(source).unwrap_err();
            for expected in [site, reason, help] {
                assert!(error.contains(expected), "{source}: {error}");
            }
        }
    }

    #[test]
    fn fixed_open_diagnostics_preserve_literal_errors() {
        use crate::modules::SourceGraph;

        for source in [
            "mode = 'r'\nopen('data', mode)",
            "open('data', encoding=None)",
            "open('data', errors='ignore')",
            "policy = 'strict'\nopen('data', errors=policy)",
            "open('data', encoding='ascii', errors='backslashreplace')",
        ] {
            let graph = SourceGraph::single_with_mode(source, true).unwrap();
            super::lower(&graph).unwrap_or_else(|error| panic!("{source}: {error}"));
        }
        for (source, expected) in [
            ("open('data', None)", "expected str, got None"),
            ("open('data', encoding=1)", "expected str, got int"),
            ("open('data', errors=42)", "expected str, got int"),
            (
                r"open('data', encoding='\ud800')",
                "surrogate string escapes",
            ),
        ] {
            let graph = SourceGraph::single_with_mode(source, true).unwrap();
            let error = super::lower(&graph).err().expect("invalid fixed open");
            assert!(error.contains(expected), "{source}: {error}");
        }
    }

    #[test]
    fn an_untaken_append_still_checks_the_next_call_argument() {
        let source = "def take(value: int) -> int: return value\nvalues: list[int] = [3]\nif False:\n    print(values.append(True), take('wrong'))\n";
        let mut graph = crate::modules::SourceGraph::single(source).unwrap();
        let Err(error) = super::lower_with_caller_cache(&mut graph, None) else {
            panic!("expected the independent call diagnostic");
        };
        assert!(
            error
                .to_string()
                .contains(":4:37: Imre: expected int, got str"),
            "{error}"
        );
    }

    #[test]
    fn an_untaken_append_still_checks_the_argument_itself() {
        let source = "values: list[int] = [3]\nif False:\n    values.append(1 << 'wrong')\n";
        let mut graph = crate::modules::SourceGraph::single(source).unwrap();
        let Err(error) = super::lower_with_caller_cache(&mut graph, None) else {
            panic!("expected the bit shift's independent operand diagnostic");
        };
        assert!(
            error
                .to_string()
                .contains(":3:19: Imre: expected int, got str"),
            "{error}"
        );
    }

    #[test]
    fn an_opaque_operand_cannot_hide_an_independent_bad_write() {
        for earlier in [
            "dir(manager)",
            "locals()",
            "lambda item: item + manager",
            "lambda item=None, *args, **kwargs: (item, args, kwargs)",
        ] {
            let source = format!(
                "def check(manager: int) -> None:\n    earlier = {earlier}\n    items: list[int] = [3]\n    items.append(True)\ncheck(1)\n"
            );
            let mut graph = crate::modules::SourceGraph::single(&source).unwrap();
            let Err(error) = super::lower_with_caller_cache(&mut graph, None) else {
                panic!("expected to reject the bad write after {earlier}");
            };
            assert_eq!(error.kind, super::Kind::ExactType);
            assert!(error.to_string().contains(":4:18:"));
        }
    }

    #[test]
    fn a_file_context_checks_its_body_and_successors() {
        for (body, line) in [
            (
                "        items: list[int] = [3]\n        items.append(True)\n",
                4,
            ),
            (
                "        pass\n    items: list[int] = [3]\n    items.append(True)\n",
                5,
            ),
        ] {
            let source = format!(
                "def check(path: str) -> None:\n    with open(path) as stream:\n{body}check('test.txt')\n"
            );
            let mut graph = crate::modules::SourceGraph::single(&source).unwrap();
            let Err(error) = super::lower_with_caller_cache(&mut graph, None) else {
                panic!("expected the independent list operand to fail");
            };
            assert_eq!(error.kind, super::Kind::ExactType);
            assert!(error.to_string().contains(&format!(":{line}:")));
            assert!(error.to_string().contains("expected int, got bool"));
        }
    }

    #[test]
    fn fractions_use_python_numeric_equality() {
        use crate::modules::SourceGraph;
        let source = "from fractions import Fraction\nprint(Fraction(3, 6) == Fraction(1, 2))\n";
        let graph = SourceGraph::single_with_mode(source, true).unwrap();
        let error = super::lower(&graph)
            .err()
            .expect("numeric comparison requires the Python method");
        assert!(error.contains("Fraction numeric comparison"), "{error}");
    }

    #[test]
    fn a_closed_false_guard_can_skip_private_temporaries_but_not_change_scope() {
        use crate::modules::SourceGraph;
        let source = "def find(text: str, sep: None) -> int:\n    i = 0\n    if sep:\n        index = text.rfind(sep)\n        i = max(i, index)\n    return i\nprint(find('hi', None))\n";
        let graph = SourceGraph::single_with_mode(source, true).unwrap();
        super::lower(&graph).unwrap();
        let observes_name = format!("index = 42\n{}", source.replace("return i", "return index"));
        let graph = SourceGraph::single_with_mode(&observes_name, true).unwrap();
        assert!(super::lower(&graph).is_err());
    }

    #[test]
    fn unreachable_returns_do_not_widen_a_fixed_result_or_change_local_scope() {
        use crate::modules::SourceGraph;
        let source = r#"
def mark(value: str) -> str:
    print(value)
    return value

def prefix(value: str):
    if isinstance(mark(value), bytes):
        return b"prefix"
    else:
        return "prefix"

def need(text: str) -> str:
    return text + "!"

print(need(prefix("checked")))
"#;
        let graph = SourceGraph::single_with_mode(source, true).unwrap();
        super::lower(&graph).unwrap();
        let graph = SourceGraph::single_with_mode(source, false).unwrap();
        let error = super::lower(&graph)
            .err()
            .expect("strict checking keeps both alternatives");
        assert!(error.contains("expected str, got str | bytes"), "{error}");
        let shadows = "outer = 7\ndef f(text: str):\n    if isinstance(text, bytes):\n        return (outer := 8)\n    return outer\nprint(f('s'))\n";
        let graph = SourceGraph::single_with_mode(shadows, true).unwrap();
        assert!(super::lower(&graph).is_err());
    }

    #[test]
    fn reachable_literal_bindings_follow_the_known_instance_branch() {
        use crate::modules::SourceGraph;
        let source = r#"
def choose(value: str) -> str:
    if isinstance(value, bytes):
        sep = b"/"
        prefix = b""
    else:
        prefix = ""
        sep = "/"
    return prefix + sep
print(choose("x"))
"#;
        let graph = SourceGraph::single_with_mode(source, true).unwrap();
        assert!(super::lower(&graph).is_ok());
        let mut graph = SourceGraph::single_with_mode(source, false).unwrap();
        let report = super::lower_with_caller_cache(&mut graph, None)
            .err()
            .expect("the two suites require different storage");
        assert_eq!(report.kind, super::Kind::UnsupportedRepresentation);
        let error = crate::check(source).unwrap_err();
        assert!(
            error.contains("expected bytes, got str")
                && error.contains("separate variable for the new value of `prefix`"),
            "{error}"
        );
    }

    #[test]
    fn earlier_functions_must_not_observe_a_future_exception_binding() {
        use crate::modules::SourceGraph;
        let callback = "def later():\n    raise RecursionError('private')\n";
        let binding = "class RecursionError(Exception):\n    pass\n";
        for earlier in [
            "later()\n",
            "def relay():\n    later()\nrelay()\n",
            "def get(value=RecursionError):\n    return value\n",
        ] {
            let source = format!("{callback}{earlier}{binding}");
            assert!(crate::check(&source).is_err());
        }
        let unused = format!("{callback}{binding}print('ok')\n");
        let graph = SourceGraph::single_with_mode(&unused, true).unwrap();
        assert!(super::lower(&graph).is_ok());
    }

    #[test]
    fn type_guard_is_a_checked_declaration_in_full_module_mode() {
        crate::check(include_str!(
            "../../../tests/fixtures/calls/guard_return.py"
        ))
        .unwrap();
    }

    #[test]
    fn annotations_do_not_create_literal_or_guard_evidence() {
        for src in [
            "from typing import TypeGuard\ndef guard(n: int) -> TypeGuard[int]:\n    return 7\nprint(guard(0))\n",
            "from typing import Literal\ndef takes(x: tuple[Literal['x'], int]) -> int:\n    return x[1]\ndef use(x: tuple[str, int]) -> int:\n    return takes(x)\nprint(use(('other', 7)))\n",
            "from typing import Literal\ndef takes(x: tuple[str, int]) -> int:\n    return x[1]\ndef use(x: tuple[Literal['x'], int] | None) -> int:\n    return takes(x)\nprint(use(None))\n",
        ] {
            assert!(crate::check(src).is_err());
        }
    }

    #[test]
    fn recursive_depth_counts_ancestors_and_descendants_but_not_siblings() {
        use std::collections::HashSet;
        // 0 -> 1 <-> 2 -> 3, plus 0 -> 4 -> 5 and 6 -> 3.
        let graph = [
            HashSet::from([1, 4]),
            HashSet::from([2]),
            HashSet::from([1, 3]),
            HashSet::new(),
            HashSet::from([5]),
            HashSet::new(),
            HashSet::from([3]),
        ];
        let entries = super::recursive_call_entries(&graph);
        use crate::ir::SourceFrame::{Bounded, Depth};
        assert!(matches!(
            super::recursion_frames(&graph, &entries, std::iter::empty()).as_slice(),
            [
                Some(Bounded),
                Some(Depth),
                Some(Depth),
                Some(Depth),
                None,
                None,
                None
            ]
        ));
        // A formatter may reach 4 through an erased callback from anywhere,
        // including inside the recursive cycle. Its calls must still check.
        assert!(matches!(
            super::recursion_frames(&graph, &entries, std::iter::once(4)).as_slice(),
            [
                Some(Bounded),
                Some(Depth),
                Some(Depth),
                Some(Depth),
                Some(Depth),
                Some(Depth),
                Some(Bounded)
            ]
        ));
    }

    #[test]
    fn long_call_chains_can_be_checked_with_or_without_a_cycle() {
        use std::collections::HashSet;

        let mut graph: Vec<_> = (1..=40_000).map(|id| HashSet::from([id])).collect();
        graph.push(HashSet::new());
        assert!(super::recursive_call_entries(&graph).is_empty());
        graph.last_mut().unwrap().insert(0);
        assert_eq!(super::recursive_call_entries(&graph), HashSet::from([0]));
        graph[1].insert(1);
        assert_eq!(super::recursive_call_entries(&graph), HashSet::from([0, 1]));

        let graph = [
            HashSet::from([1, 2]),
            HashSet::from([2]),
            HashSet::from([1]),
        ];
        assert_eq!(super::recursive_call_entries(&graph), HashSet::from([2]));
    }

    #[test]
    fn literal_string_comprehensions_keep_inline_iteration() {
        crate::compile(
            "values = [outer + inner for outer in [\"a\", \"b\"] for inner in [\"1\", \"2\"]]\nprint(len(values))\n",
            &crate::CompileOptions::default(),
        )
        .unwrap();
    }

    #[test]
    fn literal_membership_and_find_presence_filter_the_guarded_split() {
        let llvm = crate::compile(
            include_str!("../../../tests/fixtures/iterator_pipelines/split_matches.py"),
            &crate::CompileOptions::default(),
        )
        .unwrap();
        assert_eq!(
            llvm.matches("call ptr @imre_str_matching_split_iter(")
                .count(),
            4
        );
    }

    #[test]
    fn split_find_filter_requires_literal_whole_field_presence() {
        let llvm = crate::compile(
            r#"
def scan(text: str, needle: str) -> None:
    for i, field in enumerate(text.split("|")):
        if field.find("x", -2) >= 0:
            print(i)
    for i, field in enumerate(text.split("|")):
        if field.find("x") >= -1:
            print(i)
    for i, field in enumerate(text.split("|")):
        if field.find(needle) != -1:
            print(i)
    for i, field in enumerate(text.split("|")):
        if text.find("x") > -1:
            print(i)
scan("xx|y", "x")
"#,
            &crate::CompileOptions::default(),
        )
        .unwrap();
        assert!(!llvm.contains("call ptr @imre_str_matching_split_iter("));
    }

    #[test]
    fn plain_native_keeps_intermediate_containers() {
        let source = r#"
def scan(text: str, mapping: dict[str, int]) -> int:
    for i, line in enumerate(text.split("\n")):
        if "match" in line:
            print(i)
    print(text[:3] == text)
    values = [mapping[ch] for ch in text]
    return sum(values[1:])
"#;
        for plain_native in [false, true] {
            let options = crate::CompileOptions {
                plain_native,
                ..Default::default()
            };
            let llvm = crate::compile(source, &options).unwrap();
            for fused in [
                "call ptr @imre_str_matching_split_iter(",
                "call i32 @imre_str_slice_equal(",
                "call ptr @imre_dict_gather_str_int(",
                "call i64 @imre_list_slice_sum(",
            ] {
                assert_eq!(llvm.contains(fused), !plain_native, "{fused}");
            }
            assert_eq!(llvm.contains("call ptr @imre_str_split("), plain_native);
        }
    }

    #[test]
    fn byte_split_fuses_only_the_immediately_consumed_list() {
        let llvm = crate::compile(
            include_str!("../../../tests/fixtures/iterator_pipelines/split_fields.py"),
            &crate::CompileOptions::default(),
        )
        .unwrap();
        assert_eq!(
            llvm.matches("call ptr @imre_str_split_byte_iter(").count(),
            2
        );
        assert_eq!(llvm.matches("call ptr @imre_str_split(").count(), 4);
    }

    #[test]
    fn splitlines_fuses_only_the_immediately_consumed_list() {
        let llvm = crate::compile(
            r#"
from pathlib import Path

def scan(text: str, path: Path, start: str) -> None:
    for line in text.splitlines():
        print(line)
    for i, line in enumerate(path.read_text().splitlines(), int(start)):
        print(i)
        print(line)
    lines = text.splitlines()
    for line in lines:
        print(line)
    print(len(lines))
scan("a\nb", Path("lines.txt"), "4")
"#,
            &crate::CompileOptions::default(),
        )
        .unwrap();
        assert_eq!(
            llvm.matches("call ptr @imre_str_splitlines_iter(").count(),
            2
        );
        assert_eq!(llvm.matches("call ptr @imre_str_splitlines(").count(), 1);
        let (_, after_read) = llvm.split_once("call ptr @imre_path_read_text(").unwrap();
        let (_, after_cursor) = after_read
            .split_once("call ptr @imre_str_splitlines_iter(")
            .unwrap();
        assert!(after_cursor.contains("call i64 @imre_int_parse("));
    }

    #[test]
    fn literal_integer_rows_do_not_allocate_the_table_or_tuples() {
        let source = "def dot(x: int, y: int) -> int:\n    total = 0\n    for a, b in [(-1, 0), (1, 0), (0, -1), (0, 1)]:\n        total = total * 17 + a * x + b * y\n    return total\nprint(dot(5, 7))\n";
        let llvm = crate::compile(source, &crate::CompileOptions::default()).unwrap();
        assert!(!llvm.contains("call ptr @imre_seq_new("));
        assert!(!llvm.contains("call ptr @imre_record_try_new"));
        for input in [
            "[(1, 0), (0, y)]",
            "[(1, 0), (0, 123456789123456789123456789)]",
            "[(0, 0), (1, 1), (2, 2), (3, 3), (4, 4), (5, 5), (6, 6), (7, 7), (8, 8)]",
        ] {
            let other = source.replace("[(-1, 0), (1, 0), (0, -1), (0, 1)]", input);
            let llvm = crate::compile(&other, &crate::CompileOptions::default()).unwrap();
            assert!(llvm.contains("call ptr @imre_seq_new("), "{input}");
        }
    }

    #[test]
    fn small_literal_string_loops_elide_container_allocations() {
        for length in [1, 2, 8] {
            let values = vec!["\"value\""; length].join(", ");
            let source = format!(
                "def measure() -> int:\n    count = 0\n    for value in [{values}]:\n        count += len(value)\n    return count\nprint(measure())\n"
            );
            let llvm = crate::compile(&source, &crate::CompileOptions::default()).unwrap();
            assert!(!llvm.contains("call ptr @imre_seq_new("));
            assert!(!llvm.contains("call i32 @imre_seq_append("));
            assert!(!llvm.contains("call ptr @imre_record_try_new("));
        }
    }

    #[test]
    fn other_string_list_loops_keep_their_containers() {
        for source in [
            "values = [\"a\", \"b\"]\nfor value in values:\n    print(value)\n",
            "for value in (values := [\"a\", \"b\"]):\n    print(value)\n",
            "suffix = \"b\"\nfor value in [\"a\", suffix]:\n    print(value)\n",
            "for value in [\"1\", \"2\", \"3\", \"4\", \"5\", \"6\", \"7\", \"8\", \"9\"]:\n    print(value)\n",
        ] {
            let llvm = crate::compile(source, &crate::CompileOptions::default()).unwrap();
            assert!(llvm.contains("call ptr @imre_seq_new("), "{source}");
        }
    }

    #[test]
    fn fields_can_own_a_concrete_subclass_of_the_declared_type() {
        use super::{ClassInfo, Type, Types};

        let types = Types::default();
        types.add_concrete_subclass(1, &[0]);
        let mut fields = vec![vec![], vec![], vec![types.list(Type::Class(0))]];
        assert_eq!(ClassInfo::cyclic_field_root(&fields, &types), None);
        fields[1].push(Type::Class(2));
        assert!(ClassInfo::cyclic_field_root(&fields, &types).is_some());
    }

    #[test]
    fn deeply_nested_field_graphs_preserve_cycle_detection() {
        use super::{ClassInfo, Type, Types};

        let types = Types::default();
        let mut fields: Vec<_> = (1..=20_000)
            .map(|id| vec![types.list(Type::Class(id))])
            .collect();
        fields.push(vec![Type::Int]);
        assert_eq!(ClassInfo::cyclic_field_root(&fields, &types), None);
        fields.last_mut().unwrap().push(types.list(Type::Class(0)));
        assert_eq!(ClassInfo::cyclic_field_root(&fields, &types), Some(0));
    }
}
