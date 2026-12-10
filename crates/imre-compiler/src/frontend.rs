//! Enforces the closed typed subset independently of gradual Python typing.

use ruff_python_ast::CmpOp;
use ruff_python_ast::UnaryOp;
use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::result::Result as StdResult;
use std::sync::Arc;

pub(crate) use imre_ast::exceptions::builtin_id as exception_kind;
use imre_ast::source_encoding::is_utf8_codec;
use ruff_python_ast as ast;
use ruff_text_size::{Ranged, TextRange, TextSize};

use crate::classes::Classes;
use crate::ir::{
    self, Binary, Builtin, Compare, Expr, ExprKind, RegexCapture, Statement, Type, WordMembers,
};
use crate::modules::{Binding, DefinitionId, Intrinsic, ModuleId, SourceGraph};
use crate::narrowing;
use crate::types::Types;

pub(crate) mod phase;
// Checkers and their expression modules propagate signature dependencies with errors.
// Terminal-only validation and the graph driver use the standard Result.
use phase::{Diagnostic, Failure, Kind, Result, TypeDeclaration};

mod annotation_operands;
mod annotations;
pub(crate) use annotation_operands::AnnotationBody;
pub(crate) use annotations::{
    parameter_annotations, spelling as annotation_spelling, typing_generic,
};
pub(crate) use function_scope::ClassAnnotations;
mod argparse;
mod ascii;
mod assertion_syntax;
mod assignments;
mod asyncio;
mod binascii;
mod bytes;
mod cache_paths;
mod cached_properties;
mod calendar;
mod call_binding_errors;
pub(crate) use call_binding_errors::bind_source;
mod callables;
mod caller_cache;
mod calls;
mod chainmap;
mod class_data;
mod closed_calls;
mod cmp_keys;
mod codecs;
pub(crate) use codecs::missing_codecs_note;
mod comprehensions;
mod consuming_lists;
mod contexts;
mod contextvars;
mod copying;
mod count_elements;
mod counter;
mod csv;
mod dataclass_values;
mod defaultdict;
mod defaultdict_factory;
mod deque;
mod dispatch;
mod doctest;
mod tensor;
mod documents;
mod dyn_values;
mod enums;
mod errno;
mod exception_forwarders;
mod expandtabs;
mod expansions;
mod field_facts;
mod fixed_body_source;
pub(crate) use fixed_body_source::{FixedAttribute, FixedBodySource};
mod fixed_tuples;
mod fnmatch;
mod format_cursors;
mod fractions;
mod fromkeys;
mod fstrings;
use fstrings::FStringLiteral;
mod fspath;
mod function_caches;
pub(crate) mod function_scope;
mod function_text;
mod functools;
mod hash_file;
mod hashlib;
mod http_server;
mod import_errors;
mod inference;
mod inspect;
mod iterables;
mod itertools;
mod joined_lines;
mod json;
mod keyword_forwarding;
mod linecache;
mod literals;
mod local_classes;
mod local_functions;
mod logging;
mod logging_formatters;
mod logging_locks;
mod logging_records;
mod mapping_abc;
mod mapping_choice;
mod matching;
pub(crate) mod module_source;
mod module_specs;
mod module_starts;
mod module_values;
mod namedtuples;
mod namespaces;
mod native_generators;
mod ord;
mod os;
mod partials;
mod patchset;
mod paths;
mod pipelines;
mod posixpath;
mod powers;
mod processes;
mod projected_equality;
mod projection_keys;
mod properties;
mod random;
mod readiness;
mod record_inputs;
mod records;
mod regex;
mod registered;
mod required_sites;
#[cfg(test)]
pub(crate) use registered::booleans::{ExpressionInput, SourceOperand};
pub(crate) use registered::booleans::{ExpressionSites, Selection as ExpressionSelection};
#[cfg(test)]
pub(crate) use registered::values::registered_value;
pub(crate) use registered::values::{
    ModuleSource as RegisteredModuleSource, RegisteredSource, exec_literal_text,
    exec_source_operand, packed_arguments, push_codepoints, scan_literals,
    validate_docstring_literals,
};
pub(crate) use registered::{
    AnnotationExpression, AnnotationProvider, CheckedProvider, DeclarationSite, FixedFunctions,
    FrameArguments, FrameInputs, FrameSite, FrameSlots, LexicalOperands, NamedBody, OperandRefusal,
    ParameterAnnotations, ParameterEvaluator, PhysicalOperand, PreparedRefusal, RegisteredBody,
    RegisteredFunction, RegisteredGenerator, RegisteredLambda, RegisteredScope, RegisteredSuite,
    SuitePreparation, TypeParameterValues, annotation_expression, registered_sites,
};
pub(crate) use registered::{LocalBinding, RegisteredClass, RegisteredOperand, RegisteredRegion};
#[cfg(test)]
pub(crate) use registered::{StatementSites, booleans::OwnedExpression};
pub(crate) use required_sites::RequiredSite;
mod members;
mod selectors;
mod sequences;
mod shutil;
mod sign_parameters;
pub(crate) use sign_parameters::only_compares_zero;
mod single_dispatch;
mod netstd;
mod socket;
mod threads;
pub(crate) mod special_methods;
mod statements;
use statements::StatementLowering;
mod stdlib;
pub(crate) use stdlib::literal_replace_mismatch;
mod string_io;
mod string_lists;
mod sys;
mod text;
mod time;
mod timed_handlers;
mod truthiness;
mod tuple_index;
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
pub(crate) use calls::{
    bind_source_arguments, fixed_bound_call_arguments, fixed_call_arguments,
    fixed_display_call_arguments, known_declared_argument, missing_required_argument,
    scalar_literal,
};
use comprehensions::Helpers;
pub(crate) use function_text::{docstring, docstring_literal};
use module_values::{Initialization, ModuleValues};

#[derive(Clone, Copy)]
enum ParameterOrigin {
    Unspecified,
    /// A source parameter without a written annotation, stub or implicit receiver type.
    Inferred,
    /// The body writes an item of another type through this inferred list.
    ListWrite {
        prior: Type,
        item: Type,
    },
    Stub,
    Source {
        declaration: TypeDeclaration,
        checks_calls: bool,
    },
}

#[derive(Clone)]
struct Signature {
    id: usize,
    physical_frame: bool,
    asynchronous: bool,
    parameter_declarations: Arc<[ParameterOrigin]>,
    /// The parameters carried as a universal word with declared members, with the
    /// union annotation that declares them.
    word_parameters: Arc<[(usize, TypeDeclaration)]>,
    params: Vec<Parameter>,
    returns: Type,
    method: Option<records::MethodContext>,
}

impl Signature {
    fn parameter_declaration(&self, index: usize) -> Option<TypeDeclaration> {
        match self.parameter_declarations.get(index)? {
            ParameterOrigin::Source {
                declaration,
                checks_calls: true,
            } => Some(*declaration),
            _ => None,
        }
    }

    /// The union annotation of a parameter carried as a word with declared members.
    fn word_parameter(&self, index: usize) -> Option<TypeDeclaration> {
        self.word_parameters
            .iter()
            .find(|(parameter, _)| *parameter == index)
            .map(|(_, declaration)| *declaration)
    }

    fn inferred_formal(&self, index: usize) -> bool {
        matches!(
            self.parameter_declarations.get(index),
            Some(ParameterOrigin::Inferred | ParameterOrigin::ListWrite { .. })
        )
    }

    /// An eager source frame reads its declared pack from the tuple bound by the Python caller.
    fn takes_positional_tuple(
        &self,
        source: &ast::StmtFunctionDef,
        session: &crate::analysis::Session,
    ) -> bool {
        !source.is_async
            && matches!(self.params.as_slice(), [param] if param.kind == ParameterKind::Variadic)
            && self.parameter_declaration(0).is_some_and(|declaration| {
                !session.is_generator_definition(declaration.module, source)
            })
    }

    fn registered_frame(&self) -> bool {
        self.method.is_none()
            && self
                .params
                .iter()
                // An unrepresented default alone belongs to the header. An incoming
                // Python argument with a written type also belongs to this frame.
                .enumerate()
                .any(|(index, param)| {
                    param.ty == Type::PythonObject
                        && (!param.has_python_default()
                            || self.parameter_declaration(index).is_some())
                })
    }
}

type InitializerDefaults = HashMap<usize, Vec<(usize, Expr)>>;

struct ClassInfo<'a> {
    types: &'a Types,
    parsers: argparse::Parsers,
    declarations: &'a Classes<'a>,
    fields: Vec<Vec<Type>>,
    methods: Vec<HashMap<String, Signature>>,
    setters: Vec<HashMap<String, Signature>>,
    /// Declared record types whose truth must be selected by concrete layout.
    truth_dispatch: HashSet<usize>,
    keyword_copies: HashSet<usize>,
    /// Original base called by a constructor with statically forwarded packs.
    forwarded_initializers: HashMap<usize, DefinitionId>,
    nonreturning_functions: HashSet<usize>,
    cached: HashMap<usize, function_caches::Policy>,
    cached_properties: cached_properties::Slots,
    setup_fields: unittest_setup::Slots,
    generators: HashSet<usize>,
    producer_items: HashMap<usize, Type>,
    caller_frame_stores: std::cell::RefCell<HashMap<usize, Box<assignments::Assigned>>>,
    contexts: HashSet<usize>,
    /// The value a generator context manager yields to its `as` target.
    context_items: HashMap<usize, Type>,
    /// Generator context managers that can finish normally after an injected exception.
    suppressing_contexts: HashSet<usize>,
}

impl<'a> ClassInfo<'a> {
    /// Resolves all nominal field types before checking constructors and methods.
    fn new(
        graph: &SourceGraph,
        types: &'a Types,
        declarations: &'a mut Classes<'a>,
    ) -> StdResult<(Self, InitializerDefaults), Diagnostic> {
        let mut initializer_defaults = InitializerDefaults::new();
        // Field annotations below already canonicalize unions of related classes.
        Self::register_hierarchy(types, declarations);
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
        let mut custom_truth = HashSet::new();
        let mut truth_dispatch = HashSet::new();
        for (id, class) in declarations.definitions.iter().enumerate() {
            if class.mapping
                || class
                    .methods
                    .iter()
                    .any(|method| matches!(method.name.as_str(), "__bool__" | "__len__"))
            {
                custom_truth.insert(id);
                // Without __bool__ the truth of a sized record is its length.
                if class.mapping
                    || class
                        .methods
                        .iter()
                        .any(|method| method.name.as_str() == "__len__")
                {
                    truth_dispatch.insert(id);
                }
                if class.abstract_methods.is_empty() {
                    // A concrete subclass can inhabit a variable annotated with any base.
                    truth_dispatch.extend(class.bases.iter().copied());
                }
            }
        }
        types.set_custom_truth(custom_truth);
        // Permit forward references while reading field annotations. Refine
        // these candidates once every record's concrete field types are known.
        // A plain class is a key when its own `__eq__` and `__hash__` read exactly its
        // stored fields. A strict build also proves nothing reassigns them.
        let mut projections = declarations
            .definitions
            .iter()
            .enumerate()
            .filter_map(|(id, class)| {
                (projection_keys::projects_fields(class)
                    && !declarations.definitions.iter().any(|other| {
                        other.bases.contains(&id) || other.storage_base == Some(id)
                    })
                    && !projection_keys::rebinds_builtins(
                        &graph.modules[class.definition.module].parsed.syntax().body,
                    )
                    && !(graph.strict()
                        && projection_keys::stored_after_construction(graph, class)))
                .then_some(id)
            })
            .collect::<HashSet<_>>();
        let mut hashable = declarations
            .definitions
            .iter()
            .enumerate()
            .filter_map(|(id, class)| {
                (class.is_uuid(graph)
                    || projections.contains(&id)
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
                        if field.name == crate::classes::EXCEPTION_ARGS_SLOT
                            || class.forwarder.is_some()
                        {
                            return Ok(Type::ObjectValue);
                        }
                        let module = &graph.modules[field.module];
                        let invalid = |message: &str| {
                            Diagnostic::at(&module.source, &field.annotation, message.to_owned())
                        };
                        annotation_in_class(
                            &field.annotation,
                            graph,
                            field.module,
                            declarations,
                            types,
                            Some(class_id),
                        )
                        .map(|ty| dyn_values::storage(graph, ty))
                        .or_else(|refusal| {
                            // A field may hold any value once the universal word exists.
                            if graph.strict() {
                                return Err(refusal);
                            }
                            if graph.resolve_type(field.module, &field.annotation)
                                == Some(Binding::Intrinsic(Intrinsic::Any))
                            {
                                return Ok(Type::Dyn);
                            }
                            // An annotation with no exact type declares a field of a plain
                            // class as the word. Each store checks that the word can
                            // carry its value; generated dataclass and enum operations
                            // keep their exact field types.
                            match refusal.inexact_annotation() {
                                Some(reason)
                                    if class.dataclass.is_none()
                                        && class.enum_members.is_none() =>
                                {
                                    graph.admit_dynamic_site(
                                        field.module,
                                        &field.annotation,
                                        reason,
                                    );
                                    if let Some(members) = word_members(
                                        &field.annotation,
                                        graph,
                                        field.module,
                                        declarations,
                                        types,
                                    ) {
                                        graph.declare_word(
                                            field.module,
                                            field.annotation.range(),
                                            members,
                                        );
                                    }
                                    Ok(Type::Dyn)
                                }
                                _ => Err(refusal),
                            }
                        })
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
                            if class.toml_hash && ty == Type::JsonObject {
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
            if class.abstract_methods.is_empty() && !class.bases.is_empty() {
                // A base can hold this class only where the layouts agree.
                let views: Vec<usize> = class
                    .bases
                    .iter()
                    .copied()
                    .filter(|&base| declarations.views_as(id, base))
                    .collect();
                types.add_concrete_subclass(id, &views);
            }
            if let Some(base) = class.storage_base
                && !fields[id].starts_with(&fields[base])
            {
                return Err(graph.modules[class.definition.module].diagnostic(
                    class.node.as_ref(),
                    "inherited fields must keep their exact types and offsets",
                ));
            }
        }
        let cached_properties = cached_properties::slots(graph, types, declarations, &mut fields)?;
        let setup_fields = unittest_setup::slots(graph, types, declarations, &mut fields)?;
        // Field types may refer back to their own class. Reference counting never
        // frees records that keep each other alive through such a cycle.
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
        projections.retain(|id| hashable.contains(id));
        types.set_projection_keys(projections);
        fn valid_keys(ty: Type, types: &Types) -> bool {
            types
                .mapping(ty)
                .map(|(key, _)| key)
                .or_else(|| types.set_element(ty))
                .is_none_or(|key| types.hashable_key(key))
                && types
                    .children(ty)
                    .into_iter()
                    .all(|child| valid_keys(child, types))
        }
        for (id, class) in declarations.definitions.iter().enumerate() {
            if class.toml_hash {
                if !fields[id]
                    .iter()
                    .all(|&ty| matches!(ty, Type::JsonObject | documents::MAP))
                {
                    return Err(graph.modules[class.definition.module].diagnostic(
                        class.node.as_ref(),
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
        for (class, field_types) in declarations.definitions.iter().zip(&fields) {
            for (field, &ty) in class.fields.iter().zip(field_types) {
                if !valid_keys(ty, types) {
                    return Err(graph.modules[field.module].diagnostic(
                        &field.annotation,
                        "record keys require a frozen dataclass with immutable comparison fields",
                    ));
                }
            }
        }
        let parsers = argparse::Parsers::collect(graph, types, declarations, &mut fields);
        // Number the classes again now that every synthetic layout has joined the table.
        Self::register_hierarchy(types, declarations);
        types.set_sealed_records(parsers.namespace_classes().collect());
        let classes = Self {
            types,
            parsers,
            truth_dispatch,
            methods: vec![HashMap::new(); fields.len()],
            setters: vec![HashMap::new(); fields.len()],
            keyword_copies: HashSet::new(),
            forwarded_initializers: HashMap::new(),
            nonreturning_functions: HashSet::new(),
            cached: HashMap::new(),
            cached_properties,
            setup_fields,
            generators: HashSet::new(),
            producer_items: HashMap::new(),
            caller_frame_stores: Default::default(),
            contexts: HashSet::new(),
            context_items: HashMap::new(),
            suppressing_contexts: HashSet::new(),
            declarations,
            fields,
        };
        Ok((classes, initializer_defaults))
    }

    /// Publishes inheritance and the class ids derived from the storage hierarchy.
    fn register_hierarchy(types: &Types, declarations: &Classes) {
        types.set_class_hierarchy(
            &declarations
                .definitions
                .iter()
                .map(|class| class.storage_base)
                .collect::<Vec<_>>(),
            declarations
                .definitions
                .iter()
                .map(|class| class.bases.clone())
                .collect(),
            (0..declarations.definitions.len())
                .map(|id| {
                    declarations.definitions[id]
                        .bases
                        .iter()
                        .copied()
                        .filter(|&base| declarations.views_as(id, base))
                        .collect()
                })
                .collect(),
        );
        types.set_field_presence(
            declarations
                .definitions
                .iter()
                .map(|class| {
                    class
                        .fields
                        .iter()
                        .map(|field| {
                            let presence = crate::classes::presence_field(&field.name);
                            let index = class
                                .fields
                                .iter()
                                .position(|other| other.name == presence)?;
                            Some((index, field.name.clone()))
                        })
                        .collect()
                })
                .collect(),
        );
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

/// Recognize a builtin name when no declaration in the module binds it.
fn module_builtin_name(module: &crate::modules::SourceModule, name: &str) -> bool {
    !module.bindings.contains_key(name)
        && (reserved_builtin_function(name) || imre_ast::providers::BUILTIN_TYPES.contains(&name))
}

pub(crate) fn reserved_builtin_function(name: &str) -> bool {
    RESERVED.contains(&name) && imre_ast::providers::BUILTIN_FUNCTIONS.contains(&name)
}

/// Whether a statement nested in the visited one binds the name.
struct BindingSearch<'a>(&'a str, &'a mut bool);

impl<'a> ast::visitor::Visitor<'a> for BindingSearch<'_> {
    fn visit_stmt(&mut self, statement: &'a ast::Stmt) {
        let mut names = Vec::new();
        crate::modules::folding::bound_names(statement, &mut names);
        *self.1 |= names.contains(&self.0);
        // A function or class body binds its own names, not the module's.
        if !matches!(
            statement,
            ast::Stmt::FunctionDef(_) | ast::Stmt::ClassDef(_)
        ) {
            ast::visitor::walk_stmt(self, statement);
        }
    }
}

/// The operand of `operand is None` (true) or `operand is not None` (false).
fn none_test(test: &ast::Expr) -> Option<(&ast::Expr, bool)> {
    let compare = test.as_compare_expr()?;
    let ([left, right], [op]) = (compare.operands.as_ref(), compare.ops.as_ref()) else {
        return None;
    };
    if !right.is_none_literal_expr() {
        return None;
    }
    match op {
        CmpOp::Is => Some((left, true)),
        CmpOp::IsNot => Some((left, false)),
        _ => None,
    }
}

/// The value of a None identity test whose operand is a name of static type None.
fn none_identity(test: &ast::Expr, condition: &Expr) -> Option<bool> {
    let (operand, _) = none_test(test)?;
    if !operand.is_name_expr() {
        return None;
    }
    // `identity_is_none` lowers the test to `IsNone(operand)`, negated for `is not`.
    fn settled(condition: &Expr) -> Option<bool> {
        match &condition.without_location().kind {
            ExprKind::Bool(truth) => Some(*truth),
            ExprKind::Unary(UnaryOp::Not, operand) => settled(operand).map(|truth| !truth),
            ExprKind::Builtin(Builtin::IsNone, values) => match values.as_slice() {
                [value] if value.ty == Type::None => Some(true),
                _ => None,
            },
            _ => None,
        }
    }
    settled(condition)
}

pub(crate) fn reserved(name: &str) -> bool {
    RESERVED.contains(&name) || exception_kind(name).is_some()
}

/// A module binding of a builtin exception name to one of the program's exception
/// classes, defined, aliased or imported, shadows the builtin wherever that binding is
/// read, as in Python; builtin raises elsewhere keep the builtin class.
pub(crate) fn builtin_exception_shadow(
    classes: &Classes,
    name: &str,
    binding: Binding,
) -> bool {
    exception_kind(name).is_some()
        && matches!(binding, Binding::Definition(def) if classes.exceptions.contains_key(&def))
}

fn debug_operand(name: &ast::ExprName, python_optimization: i32) -> Option<ExprKind> {
    (name.id == "__debug__").then(|| ExprKind::Bool(python_optimization == 0))
}

fn pattern_elements(target: &ast::Expr) -> Option<&[ast::Expr]> {
    match target {
        ast::Expr::Tuple(tuple) => Some(&tuple.elts),
        ast::Expr::List(list) => Some(&list.elts),
        _ => None,
    }
}

fn fault_frame_statement(file: String, name: &str, line: u32) -> Statement {
    let frame = Builtin::FaultFrame {
        file,
        name: name.to_owned(),
        line,
    };
    Statement::Expr(Expr {
        ty: Type::None,
        kind: ExprKind::Builtin(frame, vec![]),
    })
}

/// Resolves the project-wide call graph without changing source-level namespaces.
#[cfg(test)]
pub(crate) fn lower(graph: &SourceGraph) -> StdResult<ir::Module, String> {
    lower_current(graph, None, None, false, None)
        .map_err(|report| report.to_string())?
        .expect("a fixed set of methods cannot request another lowering")
        .into_native(graph)
        .map(|(module, _)| module)
}

#[cfg(test)]
pub(crate) fn lower_with_owners(
    graph: &mut SourceGraph,
) -> StdResult<crate::CheckedIr, Diagnostic> {
    lower_with_caller_cache(graph, None)?
        .into_native(graph)
        .map_err(Into::into)
}

pub(crate) fn lower_with_caller_cache(
    graph: &mut SourceGraph,
    mut cache: Option<&mut CallerCache>,
) -> StdResult<crate::CheckedProgram, Diagnostic> {
    let mut key_reprs = HashSet::new();
    let optional_cells = module_values::OptionalCells::default();
    loop {
        let before = key_reprs.len();
        let widened = optional_cells.borrow().len();
        let lowered = lower_current(
            graph,
            cache.take(),
            Some(&mut key_reprs),
            true,
            Some(optional_cells.clone()),
        );
        if let Err(reason) = &lowered
            && let Kind::MissingFormatter(owner) = reason.kind
        {
            key_reprs.insert(owner);
        }
        if optional_cells.borrow().len() != widened {
            continue;
        }
        if let Some(lowered) = lowered.transpose()
            && key_reprs.len() == before
        {
            return lowered;
        }
        // Only the typed subscript knows the key's class. Include its missing
        // formatter and its dependencies without admitting unrelated methods.
        graph.include_key_reprs(&key_reprs);
    }
}

fn lower_current(
    graph: &SourceGraph,
    cache: Option<&mut CallerCache>,
    key_reprs: Option<&mut HashSet<DefinitionId>>,
    pending_arguments: bool,
    optional_cells: Option<module_values::OptionalCells>,
) -> StdResult<Option<crate::CheckedProgram>, Diagnostic> {
    let mut inference = inference::Inference::default();
    inference.optional_cells = optional_cells;
    // Provisional source frames still bind their live Python arguments after admission.
    inference.source_checks.pending_arguments =
        pending_arguments && !graph.session.uses_registered_body_rules();
    let mut layout_error = None;
    let result = lower_graph(graph, cache, key_reprs, &mut inference, &mut layout_error);
    let result = layout_error.map_or(result, Err);
    match (inference.source_class_return.into_inner(), result) {
        (Some(_), Err(error)) if error.kind.is_exact_contract() => Err(error),
        (Some(guarded), _) => Err(guarded),
        (None, result) => result,
    }
}

/// A body without its native representation still has checked neighbors. Keep its
/// original diagnostic for backend selection after their source contracts have run.
fn checked_region<T>(
    result: Result<T, String>,
    graph: &SourceGraph,
    module: ModuleId,
    unavailable: &mut Option<Diagnostic>,
    capture_on_object: impl FnOnce(&Failure),
) -> StdResult<Option<T>, Diagnostic> {
    let failure = match result {
        Ok(body) => return Ok(Some(body)),
        Err(failure) => failure,
    };
    capture_on_object(&failure);
    // A selected Python class still executes in its imported module. Its layout
    // cannot invalidate the constructor contracts of other declarations.
    if graph.modules[module].is_program_source() && failure.is_representation()
        || matches!(&failure, Failure::Diagnostic(d) if d.kind == Kind::RegisteredClassDefinition)
    {
        unavailable.get_or_insert_with(|| failure.terminal_in(graph, module));
        Ok(None)
    } else {
        Err(failure.terminal_in(graph, module))
    }
}

pub(crate) fn fixed_frame_entry(function: &ast::StmtFunctionDef) -> bool {
    !function.is_async && fixed_frame_header(function)
}

fn fixed_frame_header(function: &ast::StmtFunctionDef) -> bool {
    function.decorator_list.is_empty() && fixed_frame_parameters(function)
}

fn fixed_frame_parameters(function: &ast::StmtFunctionDef) -> bool {
    function.type_params.is_none()
        && function.parameters.vararg.is_none()
        && function.parameters.kwarg.is_none()
}

/// A fixed frame can retain a bundled definition or an original provider binding.
fn fixed_frame_provider(
    graph: &SourceGraph,
    owner: DefinitionId,
    function: &ast::StmtFunctionDef,
) -> bool {
    let module = &graph.modules[owner.module];
    module.bundled
        || module.is_program_source()
            && module.bindings.get(function.name.as_str()) == Some(&Binding::Definition(owner))
}

/// A newly reachable key formatter changes the method table. Return no program until it is included.
fn lower_graph(
    graph: &SourceGraph,
    mut cache: Option<&mut CallerCache>,
    key_reprs: Option<&mut HashSet<DefinitionId>>,
    inference: &mut inference::Inference,
    layout_error: &mut Option<Diagnostic>,
) -> StdResult<Option<crate::CheckedProgram>, Diagnostic> {
    graph.clear_registered_functions();
    let types = Types::default();
    typing::collect_sites(graph, &types);
    namedtuples::collect(graph, &types)?;
    if std::env::var_os("IMRE_CLASS_FACTS").is_some_and(|value| value == "check") {
        for difference in crate::class_facts::check(graph) {
            eprintln!("class-facts: {difference}");
        }
    }
    let can_bind = graph.command_startup.is_some();
    let mut declarations = Classes::collect_layouts(graph, can_bind.then_some(&mut *layout_error))?;
    let (mut classes, mut initializer_defaults) = ClassInfo::new(graph, &types, &mut declarations)?;
    dataclass_values::validate(&classes, graph, &types)?;
    let mut signatures = HashMap::new();
    let mut definitions = Vec::new();
    let mut entry_has_live_default = false;
    let mut callable_definitions = Vec::new();
    // A source method needs its original binder and operand sites if its
    // callable layout requires a registered frame.
    let entry_may_call = graph.entry_may_call();
    let can_transfer_frames = classes
        .declarations
        .definitions
        .iter()
        .any(|class| entry_may_call(&class.definition))
        || classes
            .declarations
            .registered_classes
            .iter()
            .any(entry_may_call);
    for (module_id, module) in graph.modules.iter().enumerate() {
        if !module.executable.is_empty() {
            inference.discover_list_elements(graph, module_id, None);
        }
        for (name, binding) in &module.bindings {
            if reserved(name)
                && !module.registered_namespace
                && graph.builtin_function_shadow(name, *binding).is_none()
                && !builtin_exception_shadow(&classes.declarations, name, *binding)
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
                // Name the statement that binds it; a nested one is reported at the
                // compound statement that holds it.
                let binds = |statement: &ast::Stmt| {
                    let mut found = false;
                    ast::visitor::Visitor::visit_stmt(
                        &mut BindingSearch(name, &mut found),
                        statement,
                    );
                    found
                };
                let message = if exception_kind(name).is_some() {
                    "a static binding of a builtin exception name must be an exception class"
                } else {
                    "a static binding uses a reserved builtin name"
                };
                return Err(
                    match module.parsed.syntax().body.iter().find(|s| binds(s)) {
                        Some(statement) => module.diagnostic(statement, message),
                        None => module.diagnostic(module.parsed.syntax(), message),
                    },
                );
            }
        }
        for (statement_id, statement) in module.parsed.syntax().body.iter().enumerate() {
            let owner = DefinitionId {
                module: module_id,
                statement: statement_id,
            };
            match statement {
                ast::Stmt::Assign(assign)
                    if assign
                        .value
                        .as_list_expr()
                        .is_some_and(|list| list.elts.is_empty())
                        && let [target] = assign.targets.as_slice()
                        && target.as_name_expr().is_some_and(|name| {
                            module.bindings.get(name.id.as_str()) == Some(&Binding::Value(owner))
                        })
                        && !module.rebound_values.contains(&statement_id)
                        && graph.session.unannotated_module_store(module_id, target) =>
                {
                    inference.discover_module_list(&types, owner);
                }
                ast::Stmt::FunctionDef(function) => {
                    if !graph.includes(owner) {
                        continue;
                    }
                    if layout_error.is_some()
                        && !(module.is_program_source()
                            && fixed_frame_entry(function)
                            && function
                                .parameters
                                .iter_non_variadic_params()
                                .all(|p| p.default.is_none())
                            && graph.session.function_uses_fixed_names(
                                module_id,
                                function,
                                false,
                                |_| false,
                            ))
                    {
                        continue;
                    }
                    let cached = function_caches::policy(graph, module_id, function)?;
                    let physical_entry = (can_transfer_frames
                        || graph.registered_startup
                        || module_id == graph.entry)
                        && module.is_program_source()
                        && fixed_frame_entry(function);
                    let mut function = Cow::Borrowed(function);
                    if module.overloads.contains(&statement_id) {
                        graph.runtime_overload(module_id, function.name.range());
                        typing::strip_overload(function.to_mut());
                    }
                    let context = contexts::decorated(&function, graph, module_id);
                    if cached.is_some()
                        || context
                        || inspect::marks_function(graph, module_id, &function)
                    {
                        function.to_mut().decorator_list.clear();
                    }
                    let element = native_generators::item_type(
                        &function, graph, module_id, &classes, &types, None, context,
                    )?;
                    if context
                        && let Some(range) = native_generators::yield_expression(&function.body)
                    {
                        return Err(module.diagnostic(
                            &range,
                            "a context manager yields only in statement position",
                        ));
                    }
                    let suppresses = context && contexts::may_suppress(&function.body);
                    if element.is_some() {
                        if !context {
                            native_generators::expand_delegations(function.to_mut());
                        }
                        if cached.is_some() {
                            return Err(module.diagnostic(
                                function.as_ref(),
                                "generator functions cannot be cached",
                            ));
                        }
                        let range = function.returns.as_ref().unwrap().range();
                        function.to_mut().returns =
                            Some(Box::new(ast::Expr::NoneLiteral(ast::ExprNoneLiteral {
                                range,
                                node_index: ast::AtomicNodeIndex::NONE,
                            })));
                    }
                    let defaults = if cached.is_some() || !function.decorator_list.is_empty() {
                        // A wrapper can distinguish omitted keywords from explicitly supplied defaults.
                        keyword_forwarding::Defaults::local(module_id)
                    } else {
                        keyword_forwarding::prepare(
                            graph,
                            module_id,
                            &mut function,
                            classes.declarations,
                            None,
                        )
                    };
                    let mut signature = match signature(
                        &function,
                        &function.decorator_list,
                        graph,
                        defaults,
                        &classes,
                        None,
                        inference,
                    ) {
                        Ok(signature) => signature,
                        Err(_) if layout_error.is_some() => continue,
                        Err(error) => {
                            let error = error.with_path(&module.path);
                            return Err(
                                if !module.type_guards.iter().any(|&stmt| {
                                    stmt < statement_id && module.parsed.suite()[stmt].is_if_stmt()
                                }) {
                                    error
                                } else {
                                    let missing_layout =
                                        error.kind == Kind::UnsupportedRepresentation;
                                    error.classified(Kind::GuardedSignature {
                                        owner,
                                        missing_layout,
                                        class: None,
                                    })
                                },
                            );
                        }
                    };
                    // Rewriting a top-level function takes ownership of its declaration.
                    signature.physical_frame =
                        physical_entry && matches!(function, Cow::Borrowed(_));
                    if let Some(policy) = cached {
                        if signature.asynchronous
                            || function.returns.is_none()
                            || !signature.params.iter().all(|p| {
                                function_caches::cache_parameter(&types, p.ty)
                                    && p.default.is_none()
                                    && matches!(
                                        p.kind,
                                        ParameterKind::PositionalOnly
                                            | ParameterKind::PositionalOrKeyword
                                    )
                            })
                        {
                            return Err(module.diagnostic(function.as_ref(), "cached functions require exact immutable positional keys and an annotated synchronous result"));
                        }
                        classes.cached.insert(signature.id, policy);
                    }
                    if context {
                        classes.contexts.insert(signature.id);
                        if suppresses {
                            classes.suppressing_contexts.insert(signature.id);
                        }
                        if let Some(element) = element.filter(|&ty| ty != Type::None) {
                            classes.context_items.insert(signature.id, element);
                        }
                    } else if let Some(element) = element {
                        classes.producer_items.insert(signature.id, element);
                    }
                    if module_id == graph.entry {
                        entry_has_live_default |= signature
                            .params
                            .iter()
                            .any(calls::Parameter::has_python_default);
                    }
                    signatures.insert(owner, signature.clone());
                    definitions.push((module_id, function, signature));
                    callable_definitions.push(owner);
                }
                ast::Stmt::Expr(value) => {
                    if let ast::Expr::StringLiteral(value) = &*value.value {
                        check_string(value, &module.source)
                            .map_err(|error| format!("{}:{error}", module.path.display()))?;
                    }
                }
                _ => {}
            }
        }
    }
    if let Some(error) = layout_error.take() {
        registered::capture(
            graph,
            &signatures,
            &definitions,
            &callable_definitions,
            &classes,
            &types,
            inference,
            registered::Capture::Declared,
            definitions.iter().filter_map(|(_, _, signature)| {
                signature.physical_frame.then_some((signature.id, None))
            }),
        );
        return Err(error);
    }
    for (class_id, class) in classes.declarations.definitions.iter().enumerate() {
        let module_id = class.definition.module;
        let module = &graph.modules[module_id];
        for statement in &class.node.body {
            if let ast::Stmt::Expr(value) = statement
                && let ast::Expr::StringLiteral(value) = &*value.value
            {
                check_string(value, &module.source)
                    .map_err(|error| format!("{}:{error}", module.path.display()))?;
            }
        }
        for (index, method) in class.methods.iter().enumerate() {
            if class.forwarder.is_some() && method.name.as_str() == "__init__" {
                continue;
            }
            // A binary special method is checked at each operator site for that operand type.
            if special_methods::templated(class, index) {
                continue;
            }
            let module_id = class.method_origins[index].module;
            let module = &graph.modules[module_id];
            let context = records::MethodContext {
                class: class_id,
                index,
            };
            let kind = class.method_kinds[index];
            // property(get, set) retains the original functions. Both spellings
            // must infer one signature even if only the property is used.
            if matches!(
                kind,
                crate::classes::MethodKind::Property | crate::classes::MethodKind::PropertySetter
            ) && let Some(original) =
                classes.methods[class_id].get(method.function.name.as_str())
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
            let (mut method, returns_iterator) =
                records::executable_method(method, context, classes.declarations, graph, &types)?;
            // A general generator method suspends on its own frame, like a function.
            let managed = contexts::decorated(&class.methods[index], graph, module_id);
            let produced = if returns_iterator
                || (!managed && !method.decorator_list.is_empty())
                || kind != crate::classes::MethodKind::Instance
            {
                None
            } else {
                native_generators::item_type(
                    &method,
                    graph,
                    module_id,
                    &classes,
                    &types,
                    Some(class_id),
                    managed,
                )?
            };
            if produced.is_some() {
                let method = method.to_mut();
                if !managed {
                    native_generators::expand_delegations(method);
                }
                let range = method.returns.as_ref().unwrap().range();
                method.returns = Some(Box::new(ast::Expr::NoneLiteral(ast::ExprNoneLiteral {
                    range,
                    node_index: ast::AtomicNodeIndex::NONE,
                })));
            }
            let keyword_copy =
                record_inputs::copies_keywords(&class.methods[index], graph, module_id);
            if keyword_copy {
                let method = method.to_mut();
                method.parameters.kwarg = None;
                // The signature and inference see its proved identity of result layout;
                // final lowering copies the concrete storage and runs its initializer.
                let receiver = method.parameters.iter_non_variadic_params().next().unwrap();
                let range = method.range;
                method.body = vec![ast::Stmt::Return(ast::StmtReturn {
                    range,
                    node_index: ast::AtomicNodeIndex::NONE,
                    value: Some(Box::new(ast::Expr::Name(ast::ExprName {
                        range,
                        node_index: ast::AtomicNodeIndex::NONE,
                        id: receiver.name().as_str().into(),
                        ctx: ast::ExprContext::Load,
                    }))),
                })]
                .into();
            }
            let (defaults, forwarded_base) = keyword_forwarding::prepare_method(
                graph,
                module_id,
                &mut method,
                context,
                classes.declarations,
            );
            // A synthesized initializer has the class statement's range. Only declared
            // methods have their own source site for a Python entry.
            let declaration = &class.methods[index];
            let physical_entry = match kind {
                crate::classes::MethodKind::Instance => fixed_frame_entry(declaration),
                crate::classes::MethodKind::Class | crate::classes::MethodKind::Property => {
                    !declaration.is_async && fixed_frame_parameters(declaration)
                }
                _ => false,
            } && class.method_origins[index] == class.definition
                && method.start() != class.node.start()
                && class.forwarder.is_none()
                && module.is_program_source()
                && defaults.forwarded.is_none();
            let mut signature = signature(
                &method,
                &method.decorator_list,
                graph,
                defaults,
                &classes,
                Some(context),
                inference,
            )
            .map_err(|error| error.with_path(&module.path))?;
            if method.name.as_str() == "__init__" {
                if signature.returns != Type::None {
                    return Err(module.diagnostic(method.as_ref(), "__init__ must return None"));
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
            } else if method.name.as_str() == "__post_init__" && signature.returns != Type::None {
                return Err(module.diagnostic(method.as_ref(), "__post_init__ must return None"));
            } else if matches!(method.name.as_str(), "__str__" | "__repr__")
                && signature.returns != Type::Str
            {
                return Err(
                    module.diagnostic(method.as_ref(), &format!("{} must return str", method.name))
                );
            }
            if let Some(base) = forwarded_base {
                classes.forwarded_initializers.insert(signature.id, base);
            }
            if keyword_copy {
                classes.keyword_copies.insert(signature.id);
            }
            if kind == crate::classes::MethodKind::Instance {
                let after_doc = usize::from(docstring_literal(&method.body).is_some());
                if module.archive.is_none()
                    && class.methods[index].decorator_list.is_empty()
                    && !signature.asynchronous
                    && matches!(&method.body[after_doc..], [ast::Stmt::Raise(_)])
                    && !imre_ast::code_flags::is_generator(&method.body)
                {
                    classes.nonreturning_functions.insert(signature.id);
                }
            }
            let table = if class.method_kinds[index] == crate::classes::MethodKind::PropertySetter {
                &mut classes.setters[class_id]
            } else {
                &mut classes.methods[class_id]
            };
            table.insert(method.name.to_string(), signature.clone());
            if managed {
                if let Some(range) = native_generators::yield_expression(&method.body) {
                    return Err(module.diagnostic(
                        &range,
                        "a context manager yields only in statement position",
                    ));
                }
                if signature.returns != Type::None {
                    return Err(module.diagnostic(
                        method.as_ref(),
                        "a generator context manager must return None",
                    ));
                }
                classes.contexts.insert(signature.id);
                if contexts::may_suppress(&method.body) {
                    classes.suppressing_contexts.insert(signature.id);
                }
                if let Some(element) = produced.filter(|&ty| ty != Type::None) {
                    classes.context_items.insert(signature.id, element);
                }
            }
            if returns_iterator {
                classes.generators.insert(signature.id);
            } else {
                // Rewriting a producer takes ownership of its declaration.
                signature.physical_frame = physical_entry && produced.is_none();
            }
            if let Some(element) = produced.filter(|_| !managed) {
                classes.producer_items.insert(signature.id, element);
            }
            definitions.push((module_id, method, signature));
            callable_definitions.push(class.definition);
        }
    }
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
        if dispatch || packed {
            signature.physical_frame = false;
        }
        if packed {
            inference.discover_packed_arguments();
        }
        // Initializers check calls before the ordinary body pass. A raise in the
        // function's outer suite prevents a normal exit unless a return bypasses it.
        if let Cow::Borrowed(source) = function
            && graph.modules[*module].is_program_source()
            && graph.session.nonreturning_function(*module, source)
        {
            classes.nonreturning_functions.insert(signature.id);
        }
    }
    let entry_statements = graph.modules[graph.entry].executable_statements();
    let inference::Solution {
        registered_parameters,
        method_returns,
        mut checked_bodies,
        suspended_bodies,
        needs_registered_entry,
        entry_needs_object,
    } = inference.solve(
        graph,
        &entry_statements,
        &callable_definitions,
        &mut definitions,
        &mut signatures,
        &mut classes,
        &types,
    )?;
    if needs_registered_entry {
        *graph.registered_entry_site.borrow_mut() = registered_entry_site(
            graph,
            &definitions,
            classes.declarations,
            &types,
        );
    }
    for (id, methods) in classes.methods.iter().enumerate() {
        if let Some(method) = methods.get("__bool__")
            && method.returns != Type::Bool
        {
            let class = &classes.declarations.definitions[id];
            return Err(graph.modules[class.definition.module]
                .diagnostic(class.node.as_ref(), "__bool__ must return bool"));
        }
    }
    if needs_registered_entry {
        checked_bodies.retain(|&id| {
            let (module, definition, signature) = &definitions[id];
            if signature.method.is_some() {
                return registered::physical_method(signature, definition, &classes).is_some();
            }
            // Top-level functions borrow the parsed declaration until a transform edits it.
            if matches!(definition, Cow::Borrowed(_)) {
                return true;
            }
            graph.modules[*module].parsed.syntax().body[callable_definitions[id].statement]
                .as_function_def_stmt()
                == Some(definition)
        });
    }
    // Fixed FILE compilations need no secondary body. A registered launch or an
    // actual representation failure can still use functions whose signatures solved.
    let pending_capture = std::cell::RefCell::new(Some(method_returns));
    let capture_slots = |prepared: &mut HashMap<_, _>, ids: &mut dyn Iterator<Item = usize>| {
        registered::capture(
            graph,
            &signatures,
            &definitions,
            &callable_definitions,
            &classes,
            &types,
            inference,
            registered::Capture::Solved(needs_registered_entry.then_some(&checked_bodies)),
            ids.map(|id| (id, prepared.remove(&id))),
        );
    };
    let slots = || definitions.iter().map(|(_, _, signature)| signature.id);
    let capture = || {
        if let Some(mut prepared) = pending_capture.take() {
            capture_slots(&mut prepared, &mut slots());
        }
    };
    for (module, function, signature) in &definitions {
        types.bind_function_site(
            *module,
            function.name.range().start().to_u32(),
            signature.id,
        );
        let annotated = function
            .parameters
            .iter_non_variadic_params()
            .zip(&signature.params)
            .filter_map(|(p, inferred)| p.annotation().map(|value| (value, inferred.ty, false)))
            .chain(
                function
                    .returns
                    .as_deref()
                    .map(|value| (value, signature.returns, true)),
            );
        for (annotation, ty, is_return) in annotated {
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
            // The solved body already checked this return in its selected Python convention.
            if is_return && ty == Type::PythonObject && suspended_bodies.contains(&signature.id) {
                continue;
            }
            let diagnostic = graph.modules[*module].diagnostic(annotation, mismatch);
            if is_return && ty == Type::PythonObject && graph.modules[*module].is_program_source() {
                capture();
                return Err(
                    diagnostic.classified(Kind::UnresolvedLayout(*module, function.start()))
                );
            }
            return Err(diagnostic);
        }
    }
    let entry_declarations = entry_has_live_default || classes.declarations.has_class_values(graph.entry)
        || graph.modules[graph.entry].parsed.syntax().body.iter().any(|stmt| {
            matches!(stmt, ast::Stmt::FunctionDef(def) if inspect::marks_function(graph, graph.entry, def))
        });
    let helpers = Helpers::new(inference.len() + graph.initializers(entry_declarations).count());
    let globals = ModuleValues::for_initializers(needs_registered_entry, inference);
    let named = graph.registered_startup && !needs_registered_entry;
    let recover_completed = std::cell::Cell::new(named);
    let defer_capture = !named && !needs_registered_entry && cache.is_none();
    let capture_on_object = |failure: &Failure| {
        if !needs_registered_entry && failure.is_object() {
            if defer_capture {
                // A settled body needs no further contract check. Keep its existing
                // recovery path while the remaining procedures finish validation.
                if !recover_completed.replace(true)
                    && let Some(prepared) = pending_capture.borrow_mut().as_mut()
                {
                    capture_slots(
                        prepared,
                        &mut slots().filter(|id| checked_bodies.contains(id)),
                    );
                }
            } else {
                capture();
            }
        }
    };
    if needs_registered_entry {
        // A checked body or a real function-value read can establish the registered binding.
        globals.missing_bindings.borrow_mut().extend(
            registered_parameters
                .iter()
                .filter(|(_, original)| !original.kind.is_object())
                .map(|(&id, original)| (id, original.clone())),
        );
    }
    let mut initializations = Vec::new();
    let mut unavailable = None;
    let mut available = HashSet::new();
    let guarded_owner = inference
        .source_class_return
        .borrow()
        .as_ref()
        .and_then(|report| match report.kind {
            Kind::GuardedSignature {
                owner,
                class: Some(_),
                ..
            } => Some(owner.module),
            _ => None,
        });
    for (module_id, range) in graph.initializers(entry_declarations) {
        // The selected provider checks its initializer. Its fixed storage need not
        // be available for the application's own declarations to be checked.
        if guarded_owner == Some(module_id) && !graph.modules[module_id].checks_source_contracts() {
            continue;
        }
        let checker = Checker::new(
            graph,
            module_id,
            &signatures,
            &classes,
            &types,
            &helpers,
            &globals,
        );
        let result = Initialization::lower(
            checker,
            &mut available,
            range,
            (!needs_registered_entry).then_some(&mut initializations),
        );
        checked_region(
            result,
            graph,
            module_id,
            &mut unavailable,
            capture_on_object,
        )
        .inspect_err(|_| {
            if needs_registered_entry || defer_capture && recover_completed.get() {
                capture();
            }
        })?;
    }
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
    let mut startup = Vec::new();
    let mut entry_source = None;
    let mut python_entry = false;
    let entry_refusal_calls = std::cell::Cell::new(None);
    let mut lower_entry = |nonreturning: &HashSet<usize>, placement_only: bool| {
        startup.clear();
        entry_source = None;
        python_entry = false;
        let module_id = graph.entry;
        let mut checker = checker_for(module_id);
        checker.module_scope = true;
        checker.nonreturning_functions = nonreturning;
        checker.record_entry_refusal = Some(&entry_refusal_calls);
        checker.placement_only = placement_only;
        let mut fixed_entry =
            if let Some((prefix, tail)) = graph.modules[module_id].executable_suffix() {
                // The Python frame must read its live module name. Keep a tail that
                // binds locals with the checker that owns their layout and contracts.
                if named
                    && let Some(guard) = tail.first()
                    && module_values::main_guard(guard)
                    && !graph
                        .session
                        .binds_module_name_from(module_id, guard.start())
                {
                    checker.registered = Some(graph.modules[module_id].registered_values(&graph.session));
                    checker.registered_local_start = Some(0);
                    checker.checked_call_contracts = true;
                    checker.frame_arguments = FrameArguments::Python;
                    python_entry = true;
                } else {
                    checker.fixed_sites = Some(fixed_body_source::SourceSites::default());
                }
                // Leave room for the declarations and their Python statement checkpoints.
                Some(Vec::with_capacity(tail.len() + 2 * prefix.len()))
            } else {
                (!checker.placement_only).then(Vec::new)
            };
        let result = checker.lower_block(&entry_statements, fixed_entry.as_mut());
        checker.finish_region(result)?;
        Ok(fixed_entry.map(|body| {
            entry_source = checker.fixed_sites.take().and_then(|sites| {
                sites.finish(
                    entry_statements.len(),
                    &body,
                    std::mem::take(&mut checker.names),
                    &checker.locals,
                    None,
                    FrameArguments::Python,
                )
            });
            checker.fault_frame(&mut startup, "<module>", TextSize::default());
            ir::Function {
                params: Vec::new(),
                returns: Type::None,
                locals: checker.locals,
                body,
            }
        }))
    };

    // A declaration that can still prove a call never returns can change which
    // module operations are reachable. Check the entry once that set is settled.
    let may_return_implicitly = |(module, def, _): &FunctionDefinition<'_>| {
        graph.session.call_may_return_implicitly(*module, def)
    };
    let after_nonreturning = std::cell::LazyCell::new(|| {
        graph.modules[graph.entry].executable_suffix()?;
        Some(
            definitions
                .iter()
                .rposition(|definition| !may_return_implicitly(definition))
                .map_or(0, |last| last + 1),
        )
    });
    // An entry checked at the final layout revision can schedule the ordinary check.
    // Its own reached call prefix decides whether fixed IR can be released.
    let guarded = guarded_owner.is_some();
    let mut early_entry =
        (!guarded && defer_capture && unavailable.is_none() && entry_needs_object)
            .then(|| lower_entry(&classes.nonreturning_functions, false));
    let discard_unplaced = matches!(&early_entry, Some(Err(reason)) if Failure::is_object(reason))
        && entry_refusal_calls.take().is_some_and(|calls| {
            // An implicitly returning callee cannot later make the refusal unreachable.
            calls
                .into_iter()
                .all(|id| definitions.get(id).is_some_and(may_return_implicitly))
        });
    // The ordinary checker supplies the unfinished physical definitions below.
    // Capture the other definitions from inference's settled results now.
    let place_live = |slot: usize| {
        let (module, _, signature) = &definitions[slot];
        needs_registered_entry
            && signature.physical_frame
            && !checked_bodies.contains(&slot)
            && graph.modules[*module].is_program_source()
            && !graph.modules[*module].bundled
    };
    if needs_registered_entry && let Some(prepared) = pending_capture.borrow_mut().as_mut() {
        capture_slots(prepared, &mut slots().filter(|&slot| !place_live(slot)));
    }
    if let Some(cache) = cache.as_deref_mut() {
        cache.validate_abi(&definitions, &globals);
    }
    let mut completed = FixedFunctions::default();
    let register = |completed: FixedFunctions, owners: &[ModuleId]| {
        completed.register(graph, owners, |module, range| {
            inference.source_checks.accepts(graph, module, range)
        });
    };
    let place_completed = |completed: &mut FixedFunctions, owners: &[ModuleId]| {
        if recover_completed.get() {
            register(std::mem::take(completed), owners);
            capture();
        } else {
            std::mem::take(completed).retain_lexical(graph, owners, defer_capture);
        }
    };
    // Other fixed definitions can still complete after a body requests an object
    // frame. Place those operations before recovery selects a second body.
    let request_recovery = |failure: &Failure| {
        if !needs_registered_entry && failure.is_object() {
            recover_completed.set(true);
        }
    };
    let mut has_wrapper_link = false;
    let mut completed_calls = classes.nonreturning_functions.clone();
    let mut body_checks = Some(&checked_bodies);
    let mut zip_sums = Vec::new();
    #[cfg(feature = "managed-dotnet")]
    let mut declaration_ranges = Vec::new();
    let mut owners = Vec::new();
    let mut call_graph = Vec::new();
    let mut class_reads = Vec::new();
    let mut body_reports = Vec::new();
    // A body can read a None cell before the function that stores its value is
    // checked. Check the storing functions first and lower again if they widen it.
    if let Some(widened) = globals.unwidened_cells(&types) {
        for (module_id, source, signature) in &definitions {
            if source.body.iter().any(module_values::declares_global) {
                let _ = lower_body(checker_for(*module_id), source.as_ref(), signature);
            }
        }
        if globals.cells_widened_since(widened) {
            return Ok(None);
        }
    }
    for (slot, (module_id, source, signature)) in definitions.iter().enumerate() {
        let prior_report = !body_reports.is_empty();
        let definition = source.as_ref();
        let module = &graph.modules[*module_id];
        let mut checker = checker_for(*module_id);
        checker.nonreturning_functions = &completed_calls;
        // A refusal in a named body leaves other definitions available to the launcher.
        let mut refused = |mut report: Diagnostic| {
            if signature.method.is_none() {
                report.in_function(
                    graph,
                    callable_definitions[signature.id],
                    phase::BodyCheck::Lowering,
                );
            }
            let check_siblings = !body_reports.is_empty() || report.function_site().is_some();
            body_reports.push(report);
            check_siblings
        };
        let original = registered_parameters.get(&signature.id);
        if suspended_bodies.contains(&signature.id) {
            continue;
        }
        let accepted = signature.registered_frame()
            && inference
                .source_checks
                .accepts(graph, *module_id, definition.range());
        if accepted || original.is_some() {
            // A checked Python frame binds its imports when the function runs. A
            // callable read also establishes this namespace for a recovered signature.
            checker.bound_function_imports =
                accepted || signature.registered_frame() && inference.used_as_value(signature.id);
            match registered::lower_definition(checker, definition, signature) {
                Ok(body) if accepted => {
                    graph.register_function(*module_id, definition.start(), body);
                    globals.missing_bindings.borrow_mut().remove(&signature.id);
                }
                Ok(_) => {
                    if let Some(original) = original {
                        globals
                            .missing_bindings
                            .borrow_mut()
                            .insert(signature.id, original.clone());
                    }
                }
                Err(error) if error.is_object() => {}
                Err(error) => {
                    if !refused(error.terminal_in(graph, *module_id)) {
                        break;
                    }
                }
            }
            continue;
        }
        // This graph will emit registered frames. Inference already checked this exact
        // definition with the settled signature; recovery owns its executable checked body.
        let registered_body = (needs_registered_entry || unavailable.is_some())
            && graph.has_registered_function(*module_id, definition.start());
        if registered_body && body_checks.is_some_and(|ids| ids.contains(&signature.id)) {
            continue;
        }
        // A registered caller, a wrapper or a prior refusal can place an unchanged
        // method in a Python frame. Keep its checked operand sites for that binder.
        let python_method = graph.registered_startup || has_wrapper_link || unavailable.is_some();
        let live = place_live(signature.id);
        let prepare_sites = live
            || !needs_registered_entry
                && (signature.method.is_none() || python_method)
                && signature.physical_frame;
        let source_function = cache.is_none() && signature.method.is_none();
        let physical_function = source_function && signature.physical_frame;
        // A later entry refusal can still place the provider's original definition.
        let provider_frame = !needs_registered_entry
            && source_function
            && matches!(source, Cow::Borrowed(_))
            && {
                let fixed_header = fixed_frame_header(definition);
                (fixed_header
                    || definition.decorator_list.is_empty()
                        && definition.type_params.is_none()
                        && signature.takes_positional_tuple(definition, &graph.session))
                    && (fixed_frame_provider(graph, callable_definitions[signature.id], definition)
                        || fixed_header
                            && graph.python_file(&module.name) == Some(*module_id)
                            && module.bindings.get(definition.name.as_str())
                                == Some(&Binding::Definition(callable_definitions[signature.id])))
            }
            && (!definition.is_async
                || graph
                    .session
                    .returns_fixed_operand(*module_id, definition, |_| false));
        let collect_sites = prepare_sites || provider_frame;
        let prepared = pending_capture.borrow_mut().as_mut().and_then(|prepared| {
            use std::collections::hash_map::Entry;
            let Entry::Occupied(mut entry) = prepared.entry(signature.id) else {
                return None;
            };
            match entry.get_mut() {
                PreparedBody::Fixed((body, _)) if collect_sites || body.facts.source.is_none() => {}
                PreparedBody::Fixed((body, _))
                    if !signature.physical_frame
                        || signature.method.is_some_and(|method| {
                            let fields = std::cell::LazyCell::new(|| {
                                checker.checked_receiver_fields(method.class, &body.function)
                            });
                            graph.session.function_reads_only(
                                *module_id,
                                definition,
                                crate::analysis::EagerDisplays::Excluded,
                                |_| true,
                                |_| false,
                                |field| field.is_some_and(|name| fields.contains(name)),
                            )
                        }) =>
                {
                    // A later Python placement can bind this same store to a live receiver.
                    if !body
                        .facts
                        .source
                        .as_ref()
                        .is_some_and(FixedBodySource::has_method_store)
                    {
                        body.facts.source = None;
                    }
                }
                PreparedBody::Attributes(_) if named && physical_function => {}
                _ => return None,
            }
            Some(entry.remove())
        });
        let (inferred, mut callable_inputs) = match prepared {
            Some(PreparedBody::Fixed(body)) => (Some(body), None),
            Some(PreparedBody::Attributes(inputs)) => (None, Some(inputs)),
            _ => (None, None),
        };
        checker.fixed_sites = (collect_sites && inferred.is_none())
            .then(|| fixed_body_source::SourceSites::new(python_method || live));
        checker.placement_only = (named || unavailable.is_some()) && cache.is_none();
        checker.discard_unplaced = discard_unplaced;
        checker.python_method_frame =
            checker.placement_only && signature.method.is_some() && signature.physical_frame;
        let mut attributes = ((signature.method.is_none() || checker.python_method_frame)
            && prepare_sites
            && checker.fixed_sites.is_some()
            && cache.is_none()
            && pending_capture.borrow().is_some())
        .then(HashMap::new);
        checker.settled_attributes = attributes.as_mut();
        let named_scalar = named
            && source_function
            && definition.returns.is_some()
            && signature.returns.builtin_scalar_name().is_some();
        let implicit_return = std::cell::LazyCell::new(|| {
            graph
                .session
                .call_may_return_implicitly(*module_id, definition)
        });
        let live_return = live && unavailable.is_some() && !*implicit_return;
        let procedure = inferred.is_none()
            && physical_function
            && signature
                .params
                .iter()
                .all(|p| !p.sign_only && (p.default.is_none() || live_return))
            && ((named_scalar
                && unavailable.is_none()
                // The indexed comprehension and its caller must use only these bindings.
                && graph.session.function_reads_only(
                    *module_id,
                    definition,
                    crate::analysis::EagerDisplays::Required,
                    |_| true,
                    |name| module_builtin_name(module, name),
                    |_| false,
                ))
                || ((signature.returns == Type::None || live_return)
                    && definition.returns.is_some()
                    && !signature.params.is_empty()
                    && signature.parameter_declarations.len() == signature.params.len()
                    && signature
                        .parameter_declarations
                        .iter()
                        .all(|origin| matches!(origin, ParameterOrigin::Source { .. })))
                || (named
                    && definition.returns.is_none()
                    && (callable_inputs.is_some()
                        || inference.has_inferred_protocol_argument(signature, &types)
                            && (unavailable.is_none()
                                || registered::SourceChecks::cached(
                                    graph,
                                    *module_id,
                                    definition.range(),
                                ) == Some(true)))));
        if procedure
            && !guarded
            && !recover_completed.get()
            && defer_capture
            && !prior_report
            && unavailable.is_none()
            && early_entry.is_none()
            && after_nonreturning.is_some_and(|first| slot >= first)
        {
            let entry = lower_entry(&completed_calls, false);
            if entry.as_ref().is_err_and(Failure::is_object) {
                recover_completed.set(true);
            }
            early_entry = Some(entry);
        }
        // Once this entry has lost its fixed layout, the selected Python frame can
        // enforce a settled function's declared result as it lowers the body.
        if live
            && physical_function
            && inferred.is_none()
            && !prior_report
            && matches!(source, Cow::Borrowed(_))
            && fixed_frame_entry(definition)
            && definition.returns.is_some()
            && registered::SourceChecks::cached(graph, *module_id, definition.range()) == Some(true)
            && (live_return && procedure
                || !procedure
                    && signature.returns.builtin_scalar_name().is_some()
                    && *implicit_return)
        {
            match registered::prepare_checked_definition(
                &checker,
                definition,
                signature,
                inference,
                None,
                registered::ReturnCheck::Live {
                    check_calls: procedure,
                },
            ) {
                Ok(Some((_, placement))) => {
                    placement.place(graph);
                    continue;
                }
                Err(failure) if !failure.is_representation() => {
                    if let Some(pending) = pending_capture.borrow_mut().as_mut() {
                        pending.insert(signature.id, PreparedBody::Rejected);
                    }
                    if !refused(failure.terminal_in(graph, *module_id)) {
                        break;
                    }
                    continue;
                }
                _ => {}
            }
        }
        let result = if let Some(body) = inferred {
            Ok(body)
        } else if recover_completed.get() && procedure
            || named_scalar
                && matches!(source, Cow::Borrowed(def) if signature.takes_positional_tuple(def, &graph.session))
        {
            registered::place_checked_definition(
                &checker,
                definition,
                signature,
                inference,
                callable_inputs.as_mut(),
                registered::ReturnCheck::Declared,
            )
            .unwrap_or_else(|| lower_body(checker, definition, signature))
        } else if physical_function
            && (live_return && procedure
                || named
                    && unavailable.is_none()
                    && (named_scalar || types.element(signature.returns).is_some())
                || (defer_capture && unavailable.is_none()
                    || named && recover_completed.get() && unavailable.is_some())
                    && definition.returns.is_some())
        {
            lower_function(checker, definition, signature, None, Some(inference))
        } else if let Some(cache) = cache.as_deref_mut().filter(|_| signature.method.is_none()) {
            cache.body(checker, definition, signature)
        } else {
            if registered_body {
                checker.fixed_sites = None;
            }
            lower_body(checker, definition, signature)
        };
        // Recovery can reuse a method's checked operands when its body lost native
        // placement under the same call facts, without a Python fallback.
        if let Some(attributes) = attributes.filter(|attributes| {
            if signature.method.is_none() {
                return !attributes.is_empty();
            }
            result
                .as_ref()
                .is_ok_and(|(body, _)| body.facts.source.is_none())
                && completed_calls.len() == classes.nonreturning_functions.len()
                && !graph.needs_object_runtime.get()
                && !graph.has_object_constructor_fallback.get()
                && graph.deferred_object_error.borrow().is_none()
        }) && let Some(prepared) = pending_capture.borrow_mut().as_mut()
        {
            prepared.insert(signature.id, PreparedBody::Attributes(attributes));
        }
        let cannot_return = match &result {
            Ok((body, _)) => body.facts.cannot_return,
            Err(refusal) => refusal.cannot_return,
        };
        let placed = match checked_region(
            result.map_err(|refusal| {
                if let Some(body) = refusal.prepared
                    && let Some(prepared) = pending_capture.borrow_mut().as_mut()
                {
                    prepared.insert(signature.id, *body);
                }
                refusal.failure
            }),
            graph,
            *module_id,
            &mut unavailable,
            request_recovery,
        ) {
            Ok(body) => body,
            Err(report) => {
                // Capture will bind any operands this definition already checked.
                let recovering = recover_completed.get();
                if defer_capture
                    && *module_id == graph.entry
                    && (!recovering
                        || pending_capture
                            .borrow()
                            .as_ref()
                            .is_some_and(|pending| !pending.contains_key(&signature.id)))
                {
                    let launch = |slot: usize,
                                  mut inputs: Option<&mut HashMap<_, _>>,
                                  collect_calls: bool,
                                  independent: bool| {
                        let (module, def, sig) = definitions.get(slot)?;
                        if !sig.physical_frame
                            || sig.method.is_some()
                            || !matches!(def, Cow::Borrowed(_))
                        {
                            return None;
                        }
                        if let Some(inputs) = inputs.as_deref_mut()
                            && inputs.values().all(|value| match value {
                                FixedAttribute::UnhighlightedCall(call) => inputs
                                    .get(call)
                                    .is_some_and(FixedAttribute::is_standalone_call),
                                site => site.is_standalone_call(),
                            })
                        {
                            graph.retain_lexical_operands(
                                *module,
                                def.start(),
                                std::mem::take(inputs),
                            );
                            return None;
                        }
                        let mut checker = checker_for(*module);
                        checker.nonreturning_functions = &completed_calls;
                        checker.frame_arguments = FrameArguments::Pending;
                        checker.boxed_calls = collect_calls.then(HashSet::new);
                        let (facts, frame) = registered::prepare_checked_definition(
                            &checker,
                            def,
                            sig,
                            inference,
                            inputs,
                            registered::ReturnCheck::Declared,
                        )
                        .ok()??;
                        frame.retain_for_launch(graph, independent && !facts.needs_fixed_callee);
                        Some(facts.calls)
                    };
                    let collect_calls = recovering
                        && !graph.has_registered_function(*module_id, definition.start());
                    if let Some(calls) = launch(signature.id, None, collect_calls, true)
                        && let Some(prior) = pending_capture.borrow_mut().as_mut()
                    {
                        for id in calls {
                            if let Some(PreparedBody::Attributes(inputs)) = prior.get_mut(&id)
                                && !inputs.is_empty()
                            {
                                launch(id, Some(inputs), false, id != signature.id);
                            }
                        }
                    }
                }
                if refused(report) {
                    continue;
                }
                break;
            }
        };
        let after_refusal = !body_reports.is_empty();
        if (!after_refusal || guarded)
            && cannot_return
            && completed_calls.insert(signature.id)
            && !needs_registered_entry
        {
            body_checks = None;
            if entry_needs_object {
                // Later calls can change the diagnostic from the rest of the initializer.
                early_entry = None;
            }
        }
        let Some((mut body, sums)) = placed else {
            continue;
        };
        has_wrapper_link |= !after_refusal && body.facts.wrapper_link;
        if live || after_refusal {
            // A prior refusal skips native placement, but the checked sibling still
            // belongs to its original signature slot when the Python frame takes it.
            if signature.physical_frame
                && let Some(source) = &mut body.facts.source
                && let Some(prepared) = pending_capture.borrow_mut().as_mut()
            {
                source.arguments = FrameArguments::Python;
                prepared.insert(signature.id, PreparedBody::Fixed((body, sums)));
            }
            continue;
        }
        if needs_registered_entry
            || (discard_unplaced || unavailable.is_some()) && body.facts.source.is_none()
        {
            // After a fixed layout fails, only bodies with a source frame can be placed.
            // Later definitions still receive the checked transfer and wrapper facts above.
            continue;
        }
        let LoweredBody { function, facts } = body;
        let FunctionFacts {
            calls,
            class_reads: mut reads,
            source,
            ..
        } = facts;
        if let Some(source) = source
            && (signature.physical_frame || provider_frame)
        {
            let slot = completed.functions.len();
            completed.frames.push((slot, definition.range(), source));
        }
        graph.ordered_reads(*module_id, &definition.body, true, &mut reads);
        let (function, calls, reads) = if let Some(&policy) = classes.cached.get(&signature.id) {
            let raw = helpers.reserve();
            helpers.finish(
                raw,
                comprehensions::Helper {
                    module: *module_id,
                    function,
                    calls,
                    class_reads: reads,
                    source_frame: false,
                },
            );
            types.register_cache_body(signature.id, raw, policy);
            let wrapper = function_caches::wrapper(signature, raw, &types, policy);
            (wrapper, HashSet::from([raw]), HashSet::new())
        } else {
            (function, calls, reads)
        };
        if sums.len() >= 2 && !classes.cached.contains_key(&signature.id) {
            zip_sums.push((completed.functions.len(), sums));
        }
        owners.push(*module_id);
        #[cfg(feature = "managed-dotnet")]
        declaration_ranges.push(definition.range());
        completed.functions.push(function);
        call_graph.push(calls);
        class_reads.push(reads);
    }
    if needs_registered_entry {
        capture();
    }
    if guarded {
        let entry = lower_entry(&completed_calls, false);
        if let Err(Failure::Diagnostic(error)) = &entry
            && error.kind.is_exact_contract()
        {
            return Err((**error)
                .clone()
                .with_path(&graph.modules[graph.entry].path));
        }
        early_entry = Some(entry);
    }
    let mut reports = body_reports.into_iter();
    if let Some(primary) = reports.next() {
        place_completed(&mut completed, &owners);
        return Err(primary.with_following(reports));
    }
    let mut factories = Vec::with_capacity(record_factories.len());
    for class in record_factories {
        let module = classes.declarations.definitions[class].definition.module;
        let checker = checker_for(module);
        let body = checked_region(
            checker.record_factory_body(class),
            graph,
            module,
            &mut unavailable,
            request_recovery,
        )
        .inspect_err(|_| place_completed(&mut completed, &owners))?;
        if let Some(helper) = body {
            factories.push(helper);
        }
    }
    let result = early_entry
        .filter(|_| guarded || unavailable.is_none())
        .unwrap_or_else(|| {
            lower_entry(
                &completed_calls,
                needs_registered_entry || unavailable.is_some(),
            )
        });
    let entry = checked_region(result, graph, graph.entry, &mut unavailable, |failure| {
        if pending_capture.borrow().is_some() {
            request_recovery(failure);
        }
    })
    .inspect_err(|_| place_completed(&mut completed, &owners))?
    .flatten();
    let reason = unavailable.or_else(|| {
        globals
            .missing_bindings
            .borrow_mut()
            .pop_first()
            .map(|(_, reason)| reason)
    });
    if reason.is_some() || needs_registered_entry {
        if let (Some(source), Some(entry)) = (entry_source, entry)
            && let Ok(frame) = source.place_in(entry, graph, graph.entry)
        {
            graph.register_initializer(graph.entry, frame);
        }
        if let Some(reason) = reason {
            place_completed(&mut completed, &owners);
            return Err(reason);
        }
        return Ok(Some(crate::CheckedProgram::Registered(None)));
    }
    if let Some(error) = graph.deferred_object_error.take() {
        register(completed, &owners);
        if named || error.kind.is_object() {
            capture();
        }
        return Err(error);
    }
    let functions = &mut completed.functions;
    let fault_enabled = graph
        .command_startup
        .as_ref()
        .is_some_and(|(flags, _)| flags.faulthandler);
    let first_initializer = functions.len() + factories.len();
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
            class_reads: HashSet::new(),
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
        class_reads.push(helper.class_reads);
    }
    let mut entry = entry.expect("source graph has an entry module");
    let starts = module_starts::Starts::place(
        graph,
        &globals,
        initializer_ids.clone(),
        &initialization_order,
        module_starts::Tables {
            functions: &mut *functions,
            owners: &mut owners,
            source_frames: &mut python_frames,
            call_graph: &mut call_graph,
            binding_reads: &mut class_reads,
        },
        &mut entry,
    );
    let mut entry_operations = EntryOperations::default();
    let mut callable_targets = crate::callables::TargetCollector::default();
    let mut names = false;
    let mut uses_builtin_module_names = false;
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
        ExprKind::Builtin(Builtin::SysGetFrameModuleName, _) => names = true,
        ExprKind::Builtin(Builtin::SysBuiltinModuleNames, _) => uses_builtin_module_names = true,
        ExprKind::Builtin(Builtin::SysSetRecursionLimit, _) => count = true,
        ExprKind::Builtin(Builtin::GeneratorFrameEnter(_), _) => generator_sites += 1,
        _ => {}
    };
    let mut validate_calls = |functions: &[ir::Function]| -> StdResult<(), Diagnostic> {
        typing::validate_functions(functions, &entry, &types, graph, &callable_definitions)?;
        let mut indirect = Vec::new();
        let mut dictionaries = callables::StoredHandlers::new();
        let mut keyword_handler = false;
        for (slot, function) in functions.iter().chain([&entry]).enumerate() {
            callables::validate_storage(
                function,
                &types,
                &mut dictionaries,
                |value| {
                    match &value.kind {
                        ExprKind::Invoke { callable, args }
                            if args.site.python().is_some()
                                && matches!(&callable.kind, ExprKind::Builtin(Builtin::DictGet, values)
                            if callables::handler_signature(values[0].ty, &types).is_some()) =>
                        {
                            keyword_handler = true;
                        }
                        _ => {}
                    }
                    callable_targets.inspect(slot, &types, value);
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
        }
        // An invalid coroutine adapter precedes a storage error anywhere in the program.
        callable_targets.deduplicate();
        callables::validate_targets(functions, &types, &callable_targets.constructed)?;
        // A handler dictionary holds callable records of one positional signature:
        // functions, bound methods and closures. A cached adapter, a wrapper link or
        // a builtin entry point of that signature does not use the record's ABI.
        if dictionaries.into_iter().any(|ty| {
            !callable_targets.closed_sources(ty, |id| {
                types.cache_adapter(id).is_none()
                    && callable_definitions
                        .get(id)
                        .and_then(|definition| signatures.get(definition))
                        .is_none_or(|signature| !signature.asynchronous)
            })
        }) {
            return Err(
                "a handler dictionary cannot store a cached, wrapped, builtin or asynchronous callable"
                    .into(),
            );
        }
        for (slot, signature) in indirect {
            if let Some(targets) = callable_targets.constructed.get(&signature) {
                call_graph[slot].extend(targets.iter().map(|target| target.function));
            }
        }
        globals.validate_initializers(
            initializer_ids.clone().zip(&initialization_order),
            graph,
            functions,
            &class_reads,
            &callable_definitions,
            &callable_targets.constructed,
            &starts,
        )?;
        if keyword_handler {
            return Err(Diagnostic::from(
                "the selected dictionary callable needs its Python frame",
            )
            .classified(Kind::ScopedObject));
        }
        Ok(())
    };
    validate_calls(functions).inspect_err(|reason| {
        if reason.kind.is_object() {
            capture_on_object(&Failure::from(reason.clone()));
        }
        place_completed(&mut completed, &owners);
    })?;
    let functions = &mut completed.functions;
    python_frames.push(true); // The program entry runs a Python module body.
    let source_functions = python_frames.iter().filter(|&&frame| frame).count();
    // Even a small call graph can exceed the recursion limit when it contains a cycle.
    let recursive_functions = recursive_call_entries(&call_graph);
    let track_frames = fault_enabled
        || names
        || count
        || source_functions + generator_sites > 1000
        || !recursive_functions.is_empty();
    if generator_sites != 0 && !track_frames {
        for function in functions.iter_mut().chain([&mut entry]) {
            ir::walk_expressions_mut(&mut function.body, &mut |value| {
                if matches!(
                    value.kind,
                    ExprKind::Builtin(
                        Builtin::GeneratorFrameEnter(_) | Builtin::GeneratorFrameLeave,
                        _
                    )
                ) {
                    value.kind = ExprKind::None;
                }
            });
        }
    }
    if !missing_key_types.is_empty()
        && let Some(key_reprs) = key_reprs
    {
        let before = key_reprs.len();
        classes.missing_key_reprs(missing_key_types, graph, &types, key_reprs);
        if key_reprs.len() != before && cache.is_none() {
            return Ok(None);
        }
    }
    let json_records = json::schemas(graph, &classes, &types, &decoded, &encoded)
        .inspect_err(|_| place_completed(&mut completed, &owners))?;
    let functions = &mut completed.functions;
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
    let selected = registered_entry(graph, functions, &entry, entry_operations)
        .inspect_err(|_| place_completed(&mut completed, &owners))?;
    if let Some(registered) = selected {
        for (order, function) in initialization_order
            .into_iter()
            .zip(completed.functions.drain(initializer_ids))
        {
            if let Some(source) = order.source
                && let Ok(frame) = source.place_in(function, graph, order.module)
            {
                graph.register_initializer(order.module, frame);
            }
        }
        let frame = if python_entry && entry.locals.is_empty() {
            RegisteredFunction::from_checked_body(entry, HashMap::new(), FrameArguments::Python)
        } else {
            entry_source.and_then(|source| source.place_in(entry, graph, graph.entry).ok())
        };
        if let Some(frame) = frame {
            graph.register_initializer(graph.entry, frame);
        }
        register(completed, &owners);
        if recover_completed.get() {
            capture();
        }
        return Ok(Some(registered));
    }
    if !can_transfer_frames && !graph.has_object_constructor_fallback.get() {
        // An uncalled class can still place its module's original checked bodies.
        // Keep those sites without retaining frames in unrelated imported modules.
        let frame_modules: HashSet<_> = classes
            .declarations
            .definitions
            .iter()
            .map(|class| class.definition.module)
            .chain(
                classes
                    .declarations
                    .registered_classes
                    .iter()
                    .map(|class| class.module),
            )
            .collect();
        if frame_modules.is_empty() {
            completed.frames = Vec::new();
        } else {
            completed
                .frames
                .retain(|(slot, _, _)| frame_modules.contains(&owners[*slot]));
        }
    }
    let mut functions = completed.functions;
    // Checkpoints above refer to the source operations. Insert native startup
    // bookkeeping into these same bodies only after their source order is checked.
    for id in initializer_ids {
        let module_id = owners[id];
        let module = &graph.modules[module_id];
        let prefix = if module.archive.is_some() {
            Some(Statement::Expr(Expr {
                ty: Type::None,
                kind: ExprKind::Builtin(
                    Builtin::ExtensionImport(module.name.rsplit('.').next().unwrap().to_owned()),
                    vec![],
                ),
            }))
        } else if fault_enabled && module_id != graph.entry {
            Some(fault_frame_statement(
                graph
                    .module_filename(module_id)
                    .to_string_lossy()
                    .into_owned(),
                "<module>",
                1,
            ))
        } else {
            None
        };
        if let Some(prefix) = prefix {
            functions[id].body.insert(0, prefix);
        }
        // A guarded module's start function runs its segments, the first time it is imported.
        let id = match starts.startup(graph, id) {
            None => id,
            Some(Some(start)) => start,
            Some(None) => continue,
        };
        startup.push(Statement::Expr(Expr {
            ty: Type::None,
            kind: ExprKind::Call(id, ir::CallArgs::positional(Vec::new())),
        }));
    }
    entry.body.splice(..0, startup);
    netstd::run_exit_callbacks(&mut entry, &globals.atexit.borrow());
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
    globals
        .class_data
        .borrow_mut()
        .extend_layouts(&mut classes.fields);
    let mut globals = globals.into_types();
    types.reserve_constructor_globals(&mut globals, &callable_targets.constructors);
    callable_targets.keep_source_frames(python_frames);
    let lowered = (
        ir::Module {
            builtin_module_sources: None,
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
    Ok(Some(crate::CheckedProgram::Native(Box::new(
        crate::FixedProgram {
            ir: lowered,
            callables: callable_targets,
            frame_sources: completed.frames,
            #[cfg(feature = "managed-dotnet")]
            declaration_ranges,
            uses_builtin_module_names,
        },
    ))))
}

#[derive(Default)]
struct EntryOperations {
    first_object: Option<(ir::ObjectCall, usize, TextRange)>,
    orders_strings: bool,
    creates_character: bool,
}

impl EntryOperations {
    fn object_call(&mut self, call: ir::ObjectCall, module: ModuleId, span: TextRange) {
        if self.first_object.is_none_or(|(kind, id, range)| {
            (call, module, span.start()) < (kind, id, range.start())
        }) {
            self.first_object = Some((call, module, span));
        }
    }

    fn record(&mut self, expr: &Expr) {
        match &expr.kind {
            ExprKind::Builtin(Builtin::ObjectCall(call, module, span), _) => {
                self.object_call(*call, *module, *span);
            }
            ExprKind::Invoke { .. }
                if let Some(ir::RegisteredCallTarget::FixedExec {
                    module, operand, ..
                }) = expr.python_call().map(|call| &call.target) =>
            {
                self.object_call(ir::ObjectCall::ExecText, *module, *operand);
            }
            ExprKind::Builtin(Builtin::Chr(..), _) => self.creates_character = true,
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
fn registered_entry(
    graph: &SourceGraph,
    functions: &[ir::Function],
    entry: &ir::Function,
    operations: EntryOperations,
) -> StdResult<Option<crate::CheckedProgram>, Diagnostic> {
    // Native text is UTF-8. A possible lone surrogate has priority over a
    // registered initializer or another operation in this graph.
    if operations.orders_strings && operations.creates_character {
        let mut code_points = Vec::new();
        for function in functions.iter().chain([entry]) {
            ir::walk_expressions(&function.body, &mut |expr| {
                if let ExprKind::Builtin(Builtin::Chr(module, call), args) = &expr.kind {
                    code_points.push((*module, *call, &args[0]));
                }
            });
        }
        let ranges = crate::ranges::analyze_functions(functions.iter().chain([entry]));
        // The first such call in source order is the reported site.
        let surrogate = code_points
            .into_iter()
            .filter(|(_, _, value)| {
                ranges
                    .integer(value)
                    .is_none_or(|range| range.min <= 0xdfff && range.max >= 0xd800)
            })
            .map(|(module, call, _)| (module, call))
            .min_by_key(|&(module, call)| (module, call.start()));
        if let Some((module, call)) = surrogate {
            graph.needs_object_runtime.set(true);
            let source = &graph.modules[module];
            return Err(Diagnostic::at(
                &source.source,
                &call,
                "ordering strings from chr() with possible surrogate values requires native Python object operations".to_owned(),
            )
            .with_path(&source.path)
            .classified(Kind::ScopedObject));
        }
    }
    if graph.registered_startup
        || graph.runtime_initializer.is_none()
            && matches!(
                operations.first_object,
                Some((ir::ObjectCall::PkgutilGetData, _, _))
            )
    {
        return Ok(Some(crate::CheckedProgram::Registered(None)));
    }
    let reason = graph
        .runtime_initializer
        .clone()
        .map(Into::into)
        .or_else(|| {
            let (call, id, operand) = operations.first_object?;
            let (name, kind) = match call {
                ir::ObjectCall::ExecText => ("exec", Kind::ScopedObject),
                ir::ObjectCall::FormatField => ("this f-string field", Kind::Ordinary),
                ir::ObjectCall::SocketSendfile => ("socket.sendfile", Kind::Object),
                ir::ObjectCall::PkgutilGetData => ("pkgutil.get_data", Kind::ScopedObject),
            };
            let source = &graph.modules[id];
            Some(
                Diagnostic::at(
                    &source.source,
                    &operand,
                    format!("{name} requires native Python object operations"),
                )
                .with_path(&source.path)
                .classified(kind),
            )
        });
    Ok(reason.map(|reason| crate::CheckedProgram::Registered(Some(reason))))
}

#[derive(Clone)]
struct LoweredBody {
    function: ir::Function,
    facts: FunctionFacts,
}

#[derive(Clone)]
struct FunctionFacts {
    needs_fixed_callee: bool,
    python_call_result: bool,
    cannot_return: bool,
    frame_arguments: FrameArguments,
    wrapper_link: bool,
    source: Option<FixedBodySource>,
    calls: HashSet<usize>,
    class_reads: HashSet<DefinitionId>,
    default_reads: Option<Vec<caller_cache::DefaultId>>,
}

type CompletedBody = (LoweredBody, HashMap<usize, zip_sums::Sum>);
struct BodyRefusal {
    /// A complete source frame can survive a refusal of the native calling convention.
    prepared: Option<Box<PreparedBody>>,
    failure: Failure,
    cannot_return: bool,
}

impl From<Failure> for BodyRefusal {
    fn from(failure: Failure) -> Self {
        Self {
            failure,
            prepared: None,
            cannot_return: false,
        }
    }
}

type BodyResult = StdResult<CompletedBody, BodyRefusal>;

#[expect(
    clippy::large_enum_variant,
    reason = "The inference and placement maps keep fixed bodies inline to avoid a heap allocation for each one."
)]
enum PreparedBody {
    Fixed(CompletedBody),
    Attributes(HashMap<TextRange, FixedAttribute>),
    Python(registered::CheckedPlacement),
    /// This definition already reported its checked source error.
    Rejected,
}

type FunctionDefinition<'a> = (ModuleId, Cow<'a, ast::StmtFunctionDef>, Signature);

/// The first parameter that makes its function need a Python frame, as a located
/// diagnostic. The solver records the other causes in `registered_causes`.
fn registered_entry_site(
    graph: &SourceGraph,
    definitions: &[FunctionDefinition<'_>],
    classes: &Classes,
    types: &Types,
) -> Option<String> {
    definitions.iter().find_map(|(module, function, signature)| {
        let source = &graph.modules[*module];
        let parameter = signature.params.iter().enumerate().find(|(index, param)| {
            param.ty == Type::PythonObject
                && if signature.method.is_none() {
                    !param.has_python_default() || signature.parameter_declaration(*index).is_some()
                } else {
                    signature.inferred_formal(*index)
                }
        });
        parameter.map(|(index, param)| {
            // The declared type says why it has no native layout.
            let declared = signature.parameter_declaration(index).and_then(|declaration| {
                function
                    .parameters
                    .iter()
                    .filter_map(|parameter| parameter.annotation())
                    .find(|written| written.range() == declaration.annotation)
                    .map(|written| (declaration.module, written))
            });
            if let Some((owner, written)) = declared
                && let Err(refusal) = annotation(written, graph, owner, classes, types)
            {
                return if refusal.starts_with(|first: char| first.is_ascii_digit()) {
                    format!("{}:{refusal}", graph.modules[owner].path.display())
                } else {
                    refusal
                };
            }
            let message = format!(
                "parameter {:?} has no native type; the checked program requires a registered entry",
                param.name
            );
            match declared {
                Some((owner, written)) => graph.modules[owner].error(written, &message),
                None => source.error(&function.name, &message),
            }
        })
    })
}

fn lower_body(
    checker: Checker<'_>,
    definition: &ast::StmtFunctionDef,
    signature: &Signature,
) -> BodyResult {
    lower_function(checker, definition, signature, None, None)
}

fn lower_function(
    mut checker: Checker<'_>,
    definition: &ast::StmtFunctionDef,
    signature: &Signature,
    registered_locals: Option<&mut HashMap<usize, registered::LocalBinding>>,
    placement: Option<&inference::Inference>,
) -> BodyResult {
    debug_assert_eq!(checker.registered.is_some(), registered_locals.is_some());
    #[cfg(test)]
    caller_cache::record_lowering(definition.name.as_str());
    let module = &checker.graph.modules[checker.module];
    let classes = checker.classes;
    let types = checker.types;
    checker.frame = LexicalFrame::Named(definition.name.id.clone());
    checker.interactive_names = module.is_doctest_case() && definition.name.as_str() == "_run_case";
    let mut params = Vec::new();
    checker.bind_function_signature(definition, signature, |slot| params.push(slot))?;
    if checker.checked_call_contracts && definition.returns.is_none() {
        // The Python frame returns the caller's live result. Inference keeps the fixed result type.
        checker.returns = Type::PythonObject;
    }
    // A live Python frame calls the original string methods and iterates the original list.
    if checker.registered_local_start.is_none() {
        checker.joined_lines = joined_lines::find(&definition.body);
        checker.consuming_lists = consuming_lists::find(&definition.body, |func| {
            checker.unshadowed_builtin(func, "sorted")
        });
    }
    let statements = checker.function_statements(definition);
    let mut cannot_return = false;
    let mut after_fixed = None;
    let (mut body, falls_through) = if module.archive.is_some() {
        let args = params.iter().map(|&slot| checker.local(slot)).collect();
        let kind = |ty| match ty {
            Type::None => Ok(0),
            Type::Int => Ok(1),
            Type::Bytes => Ok(2),
            Type::ListInt => Ok(3),
            Type::Callable(_) if types.signature(ty) == Some((vec![Type::Int], Type::Int)) => Ok(4),
            _ => Err(error(
                &module.source,
                definition,
                "native declarations currently support None, int, bytes, list[int], and Callable[[int], int]",
            )),
        };
        let call = Builtin::ExtensionCall {
            module: module.name.rsplit('.').next().unwrap().to_owned(),
            method: definition.name.to_string(),
            kinds: signature
                .params
                .iter()
                .map(|p| kind(p.ty))
                .collect::<StdResult<_, _>>()?,
            result_kind: kind(signature.returns)?,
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
        let value = checker.dispatch_record(
            class,
            checker.local(params[0]),
            definition,
            |checker, class, receiver| checker.copy_with_keywords(class, receiver, &[], definition),
        )?;
        (vec![Statement::Return(value)], false)
    } else if signature.method.is_some_and(|m| {
        checker.registered.is_none()
            && definition.name.as_str() == "__post_init__"
            && checker.normalized_record_input(m.class).is_some()
    }) {
        // The generated initializer stores the normalized field on all input paths.
        (vec![], true)
    } else {
        let mut body = Vec::new();
        let mut placed = None;
        let result = if let Some(inference) = placement {
            let helpers = checker.helpers.len();
            checker.function_body(
                definition,
                statements,
                Some(&mut body),
                Some(&mut |cx| {
                    let lost = cx.unrepresented.borrow();
                    if !cx
                        .helpers
                        .only_direct_locals_since(helpers, &cx.local_functions)
                        || lost.as_ref().is_some_and(|reason| {
                            !reason.is_object()
                                || !inference.source_checks.accepts(
                                    cx.graph,
                                    cx.module,
                                    definition.range(),
                                )
                        })
                        || signature.returns == Type::None
                            && cx
                                .settled_attributes
                                .as_ref()
                                .is_some_and(|inputs| !inputs.is_empty())
                    {
                        return false;
                    }
                    drop(lost);
                    let mut inputs = cx.settled_attributes.take();
                    placed = registered::place_checked_definition(
                        cx,
                        definition,
                        signature,
                        inference,
                        inputs.as_deref_mut(),
                        registered::ReturnCheck::AfterFixed(&mut after_fixed),
                    );
                    cx.settled_attributes = inputs;
                    placed.is_some()
                }),
            )
        } else {
            checker.function_body(definition, statements, Some(&mut body), None)
        };
        if let Some(result) = placed {
            return result;
        }
        match result {
            Ok(falls) => {
                cannot_return = checker.checked_call_cannot_return(definition, falls);
                (body, falls)
            }
            Err(failure) => return checker.finish_region(Err(failure)).map_err(Into::into),
        }
    };
    checker.finish_caller_frame_stores(signature, falls_through);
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
    if falls_through {
        match checker.returns {
            Type::None => {}
            // A registered frame returns the None handle on fallthrough.
            Type::PythonObject
                if checker.registered.is_some()
                    && (checker.registered_result_contract.is_none()
                        || checker.assigned.suppressed_exit) => {}
            Type::PythonObject
                if definition.returns.as_deref().is_some_and(|value| {
                    checker
                        .graph
                        .session
                        .bottom_return_annotation(checker.module, value)
                }) =>
            {
                return Err(checker
                    .classified_error(
                        Kind::ScopedObject,
                        definition,
                        "the return needs its checked Python frame",
                    )
                    .into());
            }
            ty @ Type::Optional(_) => body.push(Statement::Return(Expr::absent(ty))),
            _ => {
                return Err(error(
                    &module.source,
                    definition,
                    "not every path returns the declared type",
                )
                .into());
            }
        }
    }
    if checker.python_result_tail.is_some() && falls_through {
        return Err(checker
            .classified_error(
                Kind::ScopedObject,
                definition,
                "the function can fall through without a call result",
            )
            .into());
    }
    if checker.fixed_sites.is_none() {
        let flags = checker.bound_flags.values().flatten().copied().collect();
        unbound_locals::drop_unread_flags(&mut body, &flags);
    }
    if classes.generators.contains(&signature.id) {
        body = checker.generator_body(body);
    }
    // Placement can require a Python frame after the entire suite has been checked.
    let failure = match checker.finish_region(Ok(())) {
        Ok(()) => None,
        Err(failure)
            if failure.is_representation()
                && checker.fixed_sites.is_some()
                && registered_locals.is_none() =>
        {
            checker.frame_arguments = FrameArguments::Python;
            Some(failure)
        }
        Err(failure) => {
            return Err(BodyRefusal {
                failure,
                cannot_return,
                prepared: None,
            });
        }
    };
    if failure.is_none()
        && let Some(frame) = after_fixed
    {
        frame.retain_for_launch(checker.graph, true);
    }
    let mut source = None;
    if let Some(names) = registered_locals {
        names.extend(checker.namespace_bindings.drain());
        names.extend(checker.names.drain().map(|(name, slot)| {
            (
                slot,
                registered::LocalBinding {
                    name,
                    namespace: None,
                },
            )
        }));
        // The Python binder installs the public name even when the fixed checker renamed a local.
        for (slot, parameter) in params.iter().zip(&signature.params) {
            if let Some(binding) = names.get_mut(slot) {
                binding.name.clone_from(&parameter.name);
            }
        }
    } else if module.archive.is_none() {
        checker.fault_frame(&mut body, definition.name.as_str(), definition.start());
        source = checker.fixed_body_source(definition, signature, &params, statements.len(), &body);
    }
    let reusable = source.is_some();
    let finish = || checker.completed_body(params, body, source, cannot_return);
    match failure {
        Some(failure) => Err(BodyRefusal {
            failure,
            cannot_return,
            prepared: reusable.then(|| Box::new(PreparedBody::Fixed(finish()))),
        }),
        None => Ok(finish()),
    }
}

fn signature(
    function: &ast::StmtFunctionDef,
    decorators: &[ast::Decorator],
    graph: &SourceGraph,
    defaults: keyword_forwarding::Defaults,
    class_info: &ClassInfo,
    method: Option<records::MethodContext>,
    inference: &inference::Inference,
) -> StdResult<Signature, Diagnostic> {
    let classes = class_info.declarations;
    let types = class_info.types;
    let module = defaults.module;
    let source = &graph.modules[module].source;
    let owner = method.map(|context| context.class);
    let receiver = method
        .filter(|context| {
            matches!(
                context.kind(classes),
                crate::classes::MethodKind::Instance
                    | crate::classes::MethodKind::Property
                    | crate::classes::MethodKind::PropertySetter
            )
        })
        .map(|context| classes.instance(context.class));
    if method.is_none() && function.type_params.is_some() {
        let postponed = imre_ast::future_annotations(&graph.modules[module].parsed.syntax().body);
        if function_scope::type_parameter_scope(function, postponed, false, None)
            == Some(function_scope::TypeParameterScope::Function)
        {
            graph.needs_object_runtime.set(true);
        }
    }
    // The class collector has already resolved method decorators to their descriptor kinds.
    if function.type_params.is_some() || (method.is_none() && !decorators.is_empty()) {
        if decorators.iter().any(|decorator| {
            decorator.expression.as_call_expr().is_some_and(|call| {
                graph.resolve(module, &call.func) == Some(Binding::Intrinsic(Intrinsic::Wraps))
                    && graph
                        .session
                        .is_stdlib_function(module, &call.func, "functools", "wraps")
            })
        }) {
            graph.needs_object_runtime.set(true);
        }
        return Err(Diagnostic::at(
            source,
            function,
            "decorators and type parameters are unsupported".to_owned(),
        ));
    }
    let mut params = Vec::new();
    let mut parameter_types = Vec::new();
    let mut parameter_declarations = Vec::new();
    let mut word_parameters = Vec::new();
    let mut declare = |index: usize,
                       module: ModuleId,
                       annotation: Option<&ast::Expr>,
                       implicit: Option<ParameterOrigin>,
                       python_parameter: bool| {
        let origin = if let Some(annotation) = annotation
            && (python_parameter || graph.modules[module].is_program_source())
        {
            // A selected application on PYTHONPATH owns its written parameters.
            // Its live call sites still use the launcher's existing contract policy.
            ParameterOrigin::Source {
                declaration: TypeDeclaration {
                    module,
                    annotation: annotation.range(),
                },
                checks_calls: python_parameter || graph.modules[module].checks_source_contracts(),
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
    let mut none_defaults = Vec::new();
    let mut sequence_parameters = Vec::new();
    let mut document_parameters = Vec::new();
    for (index, parameter) in function.parameters.iter_non_variadic_params().enumerate() {
        let mut python_parameter = false;
        let origin = defaults
            .forwarded
            .filter(|(first, _)| index >= *first)
            .map(|(_, id)| id);
        let module = origin
            .or_else(|| {
                owner.and_then(|id| {
                    let record = &classes.definitions[id];
                    (record.generated_initializer && function.name.as_str() == "__init__")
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
            matches!(value, ast::Expr::Subscript(subscript) if annotations::sequence_annotation(graph.resolve_type(module, &subscript.value))));
        let empty_sequence = sequence
            && matches!(parameter.default.as_deref(), Some(ast::Expr::Tuple(tuple)) if tuple.elts.is_empty());
        let default = parameter.default.as_deref();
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
        let class_default = parameter.default.as_deref().and_then(|value| {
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
            // An integer constant of a native module, such as `logging.INFO`, is
            // the same value whenever the argument is omitted.
            Some(Binding::Intrinsic(
                Intrinsic::LogLevel(value) | Intrinsic::IntConstant(value),
            )) => Some(Expr::integer(value)),
            // A lambda object belongs to the function's executed header. A fixed
            // call must not construct it again when the argument is omitted.
            _ if method.is_none()
                && origin.is_none()
                && parameter.annotation().is_none()
                && default.is_some_and(ast::Expr::is_lambda_expr) =>
            {
                Some(Expr::unrepresented())
            }
            _ => capture,
        };
        let annotation = parameter.annotation().filter(|value| {
            graph.resolve(module, value) != Some(Binding::Intrinsic(Intrinsic::ArgparseNamespace))
                && namedtuples::annotation(graph, module, value, types).is_none()
        });
        let stub = positional_contract
            .as_ref()
            .and_then(|arguments| arguments.get(index))
            .copied();
        let ty = if index == 0
            && method.is_some_and(|m| m.kind(classes) == crate::classes::MethodKind::Class)
        {
            Some(Type::BuiltinClass)
        } else if let Some(receiver) = receiver
            && index == 0
        {
            if let Some(declared) = parameter.annotation()
                && annotation_in_class(declared, graph, module, classes, types, owner)? != receiver
            {
                return Err(Diagnostic::at(
                    source,
                    parameter,
                    "self annotation must name its exact class".to_owned(),
                ));
            }
            Some(receiver)
        } else {
            annotation.map(|value| {
                    if let ast::Expr::Subscript(sequence) = value
                        && annotations::sequence_annotation(graph.resolve_type(module, &sequence.value))
                    {
                        let tuple_reads = sequences::check_reads(
                            function,
                            parameter.name().as_str(),
                            empty_sequence,
                            graph,
                            module,
                            source,
                        )?;
                        let element = annotation_in_class(
                            &sequence.slice,
                            graph,
                            module,
                            classes,
                            types,
                            owner,
                        )?;
                        let list = types.list(element);
                        if tuple_reads && method.is_none() && parameter.default.is_none() {
                            sequence_parameters.push((index, list));
                        }
                        Ok(list)
                    } else if let Some(layout) = documents::annotation(graph, module, value) {
                        document_parameters.push(index);
                        Ok(if layout == documents::LIST {
                            types.list(Type::ObjectValue)
                        } else {
                            dyn_values::storage(graph, Type::ObjectValue)
                        })
                    } else {
                        annotation_in_class(value, graph, module, classes, types, owner).map(|ty| dyn_values::storage(graph, ty)).or_else(|error| {
                            // A union of built-in exact types with no exact layout
                            // declares the word together with its members.
                            if !graph.strict()
                                && let Some(reason) = error.inexact_annotation()
                                && let Some(members) =
                                    word_members(value, graph, module, classes, types)
                            {
                                graph.admit_dynamic_site(module, value, reason);
                                graph.declare_word(module, value.range(), members);
                                word_parameters.push((
                                    index,
                                    TypeDeclaration {
                                        module,
                                        annotation: value.range(),
                                    },
                                ));
                                return Ok(Type::Dyn);
                            }
                            if method.is_some() || origin.is_some() || !crate::analysis::ClosedSource::supplies_declarations(&graph.modules[module])
                                || !graph.session.has_union_parameter(module, parameter)
                                || !inference.source_checks.accepts(graph, module, parameter.range())
                            {
                                return Err(error);
                            }
                            // A union with no exact layout declares the parameter as
                            // the word, as it does a field. The word carries whichever
                            // value arrives and each operation checks what it holds.
                            if !graph.strict()
                                && let Some(reason) = error.inexact_annotation()
                            {
                                graph.admit_dynamic_site(module, value, reason);
                                return Ok(Type::Dyn);
                            }
                            python_parameter = true;
                            if default.is_some() {
                                fixed_default = Some(Expr::unrepresented());
                            }
                            Ok(Type::PythonObject)
                        })
                    }
                })
                .or_else(|| stub.map(Ok))
                .or_else(|| parameter
                    .default
                    .as_deref()
                    .filter(|value| !empty_sequence && !matches!(value, ast::Expr::Dict(dict) if dict.items.is_empty() && parameter.annotation().is_some()))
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
        if ty == Some(Type::None)
            && parameter.annotation().is_none()
            && matches!(default, Some(ast::Expr::NoneLiteral(_)))
        {
            none_defaults.push(index);
        }
        if ty == Some(Type::JsonObject) {
            document_parameters.push(index);
        }
        parameter_types.push(ty);
        // Unresolved types exist only in the discarded discovery pass. solve()
        // fills every slot before ordinary lowering can construct executable IR.
        let ty = ty.unwrap_or(Type::None);
        let kind = ParameterKind::fixed(&function.parameters, index);
        let default = parameter
            .default
            .as_deref()
            .map(|value| {
                if types.payload(ty).unwrap_or(ty) == Type::ReadOnlyObjectMapping
                    && matches!(value, ast::Expr::Dict(d) if d.items.is_empty())
                {
                    // The read-only surface exposes neither identity nor mutation.
                    let empty = Expr {
                        ty: types.dict(Type::Str, Type::ObjectValue),
                        kind: ExprKind::Dict(Vec::new()),
                    };
                    let view = Expr {
                        ty: Type::ReadOnlyObjectMapping,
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
                        return Err(Diagnostic::at(
                            source,
                            value,
                            "default requires its exact type".to_owned(),
                        ));
                    }
                    Ok(records::class_object(graph, &classes.definitions[class]))
                } else if let Some(default) = fixed_default {
                    if default.ty != ty {
                        return Err(Diagnostic::at(
                            source,
                            value,
                            "default requires its exact type".to_owned(),
                        ));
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
            if parameter.annotation().is_some() {
                None
            } else if stub.is_some() {
                Some(ParameterOrigin::Stub)
            } else if graph.modules[module].is_program_source()
                && (index != 0
                    || method.is_none_or(|m| m.kind(classes) == crate::classes::MethodKind::Static))
            {
                Some(ParameterOrigin::Inferred)
            } else {
                None
            },
            python_parameter,
        );
        params.push(Parameter {
            name: parameter.name().to_string(),
            ty,
            kind,
            default,
            sign_only: ty == Type::Float
                && parameter.annotation().is_some()
                && only_compares_zero(&function.body, parameter.name().as_str()),
        });
    }
    let pack_element = |annotation: &ast::Expr| match annotation_in_class(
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
    if let Some(pack) = function.parameters.vararg.as_deref() {
        // Annotated packs use homogeneous storage. Without an annotation a direct
        // call can instead determine the exact (possibly heterogeneous) tuple.
        let ty = if let Some(annotation) = pack.annotation() {
            let element = pack_element(annotation)?;
            sequences::check_pack_reads(function, pack.name.as_str(), graph, module, source)?;
            Some(types.list(element))
        } else {
            None
        };
        parameter_types.push(ty);
        declare(params.len(), module, pack.annotation(), None, false);
        params.push(Parameter {
            name: pack.name.to_string(),
            ty: ty.unwrap_or(Type::None),
            kind: ParameterKind::Variadic,
            default: None,
            sign_only: false,
        });
    }
    if let Some(keyword) = &function.parameters.kwarg {
        let element = keyword.annotation.as_deref().ok_or_else(|| {
            diagnostic_message(
                source,
                &**keyword,
                "keyword rest parameters need an element annotation",
            )
        })?;
        let element = pack_element(element)?;
        let ty = types.dict(Type::Str, element);
        declare(params.len(), module, keyword.annotation(), None, false);
        params.push(Parameter {
            name: keyword.name.to_string(),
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
            .returns
            .as_deref()
            .is_some_and(|value| graph.session.bottom_return_annotation(module, value));
    if inert && let Some(annotation) = function.returns.as_deref() {
        graph.checked_inert_return(module, annotation.range());
        if let ast::Expr::Name(name) = annotation {
            graph.deferred_names(module, name.range());
        }
    }
    let document_return = function
        .returns
        .as_deref()
        .and_then(|value| documents::annotation(graph, module, value));
    let word_return = std::cell::Cell::new(None);
    let returns = function
        .returns
        .as_deref()
        .filter(|_| !inert)
        .filter(|value| {
            graph.resolve(module, value) != Some(Binding::Intrinsic(Intrinsic::ArgparseNamespace))
                && namedtuples::annotation(graph, module, value, types).is_none()
        })
        .map(|value| {
            let layout = if let ast::Expr::Subscript(subscript) = value
                && annotations::sequence_annotation(graph.resolve_type(module, &subscript.value))
            {
                annotation_in_class(&subscript.slice, graph, module, classes, types, owner)
                    .map(|element| types.list(element))
            } else if document_return == Some(documents::ANY) {
                Ok(dyn_values::storage(graph, Type::ObjectValue))
            } else {
                annotation_in_class(value, graph, module, classes, types, owner)
                    .map(|ty| dyn_values::storage(graph, ty))
            };
            layout.or_else(|error| {
                // A union of built-in types with no exact layout declares the result
                // as the word, as it does a parameter: the members are its contract.
                if !graph.strict()
                    && let Some(reason) = error.inexact_annotation()
                    && let Some(members) = word_members(value, graph, module, classes, types)
                {
                    graph.admit_dynamic_site(module, value, reason);
                    graph.declare_word(module, value.range(), members);
                    word_return.set(Some(value.range()));
                    return Ok(Type::Dyn);
                }
                let source = &graph.modules[module];
                if method.is_none()
                    && error.kind == Kind::UnsupportedRepresentation
                    && error.operand_range() == Some(value.range())
                    && let Some(crate::analysis::AnnotationClass::Declaration {
                        source: Some(class),
                        ..
                    }) = graph.session.annotation_class(module, value)
                {
                    let statements = source.parsed.suite();
                    let statement =
                        statements.partition_point(|stmt| stmt.end() <= function.start());
                    if source
                        .type_guards
                        .iter()
                        .any(|&guard| guard < statement && statements[guard].is_if_stmt())
                    {
                        let owner = DefinitionId { module, statement };
                        inference
                            .source_class_return
                            .borrow_mut()
                            .get_or_insert_with(|| {
                                error
                                    .classified(Kind::GuardedSignature {
                                        owner,
                                        missing_layout: true,
                                        class: Some(class),
                                    })
                                    .with_path(&source.path)
                            });
                        return Ok(Type::PythonObject);
                    }
                }
                if graph.modules[module].archive.is_some()
                    || !graph.session.bottom_return_annotation(module, value)
                    || !inference
                        .source_checks
                        .accepts_return(graph, module, function, value)
                {
                    return Err(error);
                }
                // A later Python replacement can return a value. The written
                // contract does not prove a native call is unreachable.
                Ok(Type::PythonObject)
            })
        })
        .transpose()?
        .or(inert.then_some(Type::None))
        .or_else(|| match (receiver, function.name.as_str()) {
            (Some(_), "__init__" | "__post_init__") => Some(Type::None),
            (Some(_), "__str__" | "__repr__") => Some(Type::Str),
            (Some(_), "__bool__") => Some(Type::Bool),
            _ => None,
        });
    let id = inference.register(parameter_types, returns, none_defaults);
    if let Some(site) = word_return.get() {
        graph.declare_word_return(id, module, site);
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
        inference.discover_list_elements(graph, module, Some(function));
    }
    Ok(Signature {
        id,
        physical_frame: false,
        asynchronous: function.is_async,
        parameter_declarations: parameter_declarations.into(),
        word_parameters: word_parameters.into(),
        params,
        returns: returns.unwrap_or(Type::None),
        method,
    })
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

fn error(source: &str, node: &impl Ranged, message: &str) -> Failure {
    Diagnostic::at(source, node, message.to_owned()).into()
}

pub(crate) fn diagnostic_message(source: &str, node: &impl Ranged, message: &str) -> String {
    Diagnostic::at(source, node, message).to_string()
}

/// Lower a fixed callable after resolving the annotation in its defining scope.
pub(crate) fn callable_annotation<E>(
    types: &Types,
    slice: &ast::Expr,
    nested: impl Fn(&ast::Expr) -> StdResult<Type, E>,
    invalid: impl Fn(&'static str) -> E,
) -> StdResult<Type, E> {
    let ast::Expr::Tuple(arguments) = slice else {
        return Err(invalid(
            "Callable requires an exact parameter list and return type",
        ));
    };
    let [ast::Expr::List(parameters), returns] = arguments.elts.as_slice() else {
        return Err(invalid(
            "Callable requires Callable[[T, ...], R]; ellipsis is unsupported",
        ));
    };
    let parameters = parameters
        .elts
        .iter()
        .map(&nested)
        .collect::<StdResult<Vec<_>, _>>()?;
    Ok(types.callable(parameters, nested(returns)?))
}

/// Lower all union arms together; an intermediate pair can lack a fixed layout.
pub(crate) fn union_annotation<E>(
    types: &Types,
    union: &ast::ExprBinOp,
    nested: impl Fn(&ast::Expr) -> StdResult<Type, E>,
    invalid: impl FnOnce() -> E,
) -> StdResult<Type, E> {
    let mut pending = vec![union.right.as_ref(), union.left.as_ref()];
    let mut members = Vec::new();
    while let Some(arm) = pending.pop() {
        if let ast::Expr::BinOp(part) = arm
            && part.op == ast::Operator::BitOr
        {
            pending.extend([part.right.as_ref(), part.left.as_ref()]);
        } else {
            members.push(nested(arm)?);
        }
    }
    types.union(&members).ok_or_else(invalid)
}

/// The members of a union annotation whose every member is a built-in exact type:
/// what a universal word declared by it can hold. A union with an exact layout of
/// its own never reaches this; any other member leaves the word undeclared.
fn word_members(
    expression: &ast::Expr,
    graph: &SourceGraph,
    module: ModuleId,
    classes: &Classes,
    types: &Types,
) -> Option<WordMembers> {
    fn collect(
        expression: &ast::Expr,
        graph: &SourceGraph,
        module: ModuleId,
        classes: &Classes,
        types: &Types,
    ) -> Option<WordMembers> {
        if let ast::Expr::BinOp(union) = expression
            && union.op == ast::Operator::BitOr
        {
            let left = collect(&union.left, graph, module, classes, types)?;
            return Some(left.union(collect(&union.right, graph, module, classes, types)?));
        }
        // An alias stands for its value, read in the module that defines it, and
        // `Union[...]` and `Optional[...]` spell the same members as `|`.
        if let Some(Binding::TypeAlias(origin, index)) = graph.resolve_type(module, expression)
            && let Some(value) =
                graph.modules[origin].aliases[index].annotation_value(&graph.modules[origin])
        {
            return collect(value, graph, origin, classes, types);
        }
        if let ast::Expr::Subscript(form) = expression {
            let arguments = match &*form.slice {
                ast::Expr::Tuple(arguments) => arguments.elts.as_slice(),
                argument => std::slice::from_ref(argument),
            };
            let members = |arguments: &[ast::Expr]| {
                arguments.iter().try_fold(WordMembers::EMPTY, |all, member| {
                    Some(all.union(collect(member, graph, module, classes, types)?))
                })
            };
            match graph.resolve_type(module, &form.value) {
                Some(Binding::Intrinsic(Intrinsic::Union)) => return members(arguments),
                Some(Binding::Intrinsic(Intrinsic::Optional)) => {
                    return Some(members(arguments)?.union(WordMembers::of(Type::None)?));
                }
                _ => {}
            }
        }
        let ty = annotation(expression, graph, module, classes, types).ok()?;
        let exact = |ty: Type| match ty {
            Type::None | Type::Bool | Type::Int | Type::Float => WordMembers::of(ty),
            Type::Str | Type::Bytes | Type::ByteArray => WordMembers::of(ty),
            _ => None,
        };
        match ty {
            Type::Optional(_) => Some(exact(types.payload(ty)?)?.union(exact(Type::None)?)),
            Type::Union(_) => types
                .children(ty)
                .into_iter()
                .try_fold(WordMembers::EMPTY, |all, child| Some(all.union(exact(child)?))),
            _ => exact(ty),
        }
    }
    let members = collect(expression, graph, module, classes, types)?;
    // An int is accepted where a float is declared, and stays an int.
    let members = match (WordMembers::of(Type::Float), WordMembers::of(Type::Int)) {
        (Some(float), Some(int)) if members.contains(float) => members.union(int),
        _ => members,
    };
    (members.len() > 1).then_some(members)
}

fn annotation(
    expression: &ast::Expr,
    graph: &SourceGraph,
    module: ModuleId,
    classes: &Classes,
    types: &Types,
) -> StdResult<Type, String> {
    annotation_in_class(expression, graph, module, classes, types, None).map_err(Into::into)
}

fn annotation_in_class(
    expression: &ast::Expr,
    graph: &SourceGraph,
    module: ModuleId,
    classes: &Classes,
    types: &Types,
    owner: Option<usize>,
) -> StdResult<Type, Diagnostic> {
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
    expression: &ast::Expr,
    graph: &SourceGraph,
    module: ModuleId,
    classes: &Classes,
    types: &Types,
    source: &str,
    owner: Option<usize>,
) -> StdResult<Type, Diagnostic> {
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
    // and the ready list. The data field contains a boxed Python value.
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
    if classes.registered_classes.contains(&definition) {
        return Some(Type::PythonObject);
    }
    classes
        .ids
        .get(&definition)
        .map(|&id| match classes.instance(id) {
            Type::Class(class) => types.declared_class(class),
            other => other,
        })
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
        "bytearray" => Some(Type::ByteArray),
        "BaseException" | "Exception" => Some(Type::Exception),
        "ImportError" => Some(Type::ImportException),
        "object" => Some(Type::ObjectValue),
        _ => None,
    }
}

fn record_constructor_type(
    base: usize,
    expression: &ast::Expr,
    graph: &SourceGraph,
    source: &str,
    classes: &Classes,
    types: &Types,
    alias_depth: usize,
) -> StdResult<Type, Diagnostic> {
    let class = &classes.definitions[base];
    let index = class.initializer.ok_or_else(|| {
        Diagnostic::at(
            source,
            expression,
            "type[T] requires a declared initializer".to_owned(),
        )
    })?;
    let params = &class.methods[index].parameters;
    if params.vararg.is_some() || params.kwarg.is_some() || !params.kwonlyargs.is_empty() {
        return Err(Diagnostic::at(
            source,
            expression,
            "class factories require positional parameters".to_owned(),
        ));
    }
    let origin = class.method_origins[index].module;
    let args = params
        .iter_non_variadic_params()
        .skip(1)
        .map(|p| {
            let annotation = p.annotation().ok_or_else(|| {
                Diagnostic::at(
                    source,
                    expression,
                    "class factory parameters require exact annotations".to_owned(),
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
    Ok(types.record_constructor(base, args))
}

fn annotation_with_aliases(
    expression: &ast::Expr,
    graph: &SourceGraph,
    (module, source): (ModuleId, &str),
    classes: &Classes,
    types: &Types,
    owner: Option<usize>,
    alias_depth: usize,
) -> StdResult<Type, Diagnostic> {
    let invalid_at =
        |site: &ast::Expr, message: &str| Diagnostic::at(source, site, message.to_owned());
    let invalid = |message: &str| invalid_at(expression, message);
    if alias_depth >= 32 {
        return Err(invalid(
            "type aliases nest more than 32 levels or form a cycle",
        ));
    }
    let binding = graph.resolve_type(module, expression);
    if let Some(Binding::TypeAlias(origin, index)) = binding {
        let module = &graph.modules[origin];
        if matches!(module.aliases[index], crate::modules::TypeAlias::TypedDict) {
            return Ok(Type::JsonObject);
        }
        if let Some(value) = module.aliases[index].annotation_value(module) {
            return annotation_with_aliases(
                value,
                graph,
                (origin, &module.source),
                classes,
                types,
                owner,
                alias_depth + 1,
            );
        }
    }
    if let ast::Expr::StringLiteral(value) = expression {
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
                .classified(Kind::UnsupportedRepresentation));
            }
        };
        let body = &graph.modules[origin].parsed.syntax().body;
        let statement = body.partition_point(|stmt| stmt.end() <= name.start());
        if body
            .get(statement)
            .and_then(ast::Stmt::as_class_def_stmt)
            .is_some_and(|class| class.name.range() == name)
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
    if let ast::Expr::StringLiteral(value) = expression {
        let contents = value.value.to_str();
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
        .map_err(|message| {
            invalid(&format!("invalid quoted annotation: {message}")).classified(message.kind)
        });
    }
    if let Some(ty) = annotations::fixed_instance_type(binding) {
        return Ok(ty);
    }
    match binding {
        Some(Binding::Definition(definition)) => {
            if let Some(ty) = declaration_annotation(definition, graph, classes, types) {
                return Ok(ty);
            }
        }
        Some(Binding::RegisteredClass(_)) => {
            return Err(
                invalid("registered class requires its compiled object representation")
                    .classified(Kind::ScopedObject),
            );
        }
        Some(Binding::Intrinsic(Intrinsic::SelfType)) => {
            return owner
                .map(|id| classes.instance(id))
                .ok_or_else(|| invalid("Self is supported only inside a fixed class"));
        }
        Some(Binding::Intrinsic(Intrinsic::Readiness(ir::Readiness::New))) => {
            return Ok(Type::Poll);
        }
        Some(Binding::Intrinsic(Intrinsic::Deque)) => return Ok(types.deque(Type::Int)),
        Some(Binding::Intrinsic(Intrinsic::Counter)) => return Ok(types.counter(Type::Str)),
        Some(Binding::Intrinsic(Intrinsic::ChainMap)) => {
            return Ok(types.chainmap(Type::Str, Type::Int));
        }
        Some(Binding::Intrinsic(Intrinsic::TextIO)) => return Ok(Type::TextIO),
        Some(Binding::Intrinsic(Intrinsic::BinaryIO)) => return Ok(Type::BinaryIO),
        Some(Binding::Intrinsic(Intrinsic::JsonDecoderClass)) => return Ok(Type::JsonDecoder),
        Some(Binding::Intrinsic(Intrinsic::JsonEncoderClass)) => return Ok(Type::JsonEncoder),
        Some(Binding::Intrinsic(Intrinsic::Socket)) => return Ok(Type::Socket),
        Some(Binding::Intrinsic(Intrinsic::ThreadClass)) => return Ok(Type::Thread),
        Some(Binding::Intrinsic(Intrinsic::ThreadPoolClass)) => return Ok(Type::ThreadPool),
        Some(Binding::Intrinsic(Intrinsic::ThreadLockClass { .. })) => return Ok(Type::ThreadLock),
        // The only native io.BufferedReader is the reader socket.makefile("rb") returns.
        Some(Binding::Intrinsic(Intrinsic::ObjectRuntimeExport("io.BufferedReader"))) => {
            return Ok(Type::Native(crate::netstd::NativeClass::SocketFile));
        }
        Some(Binding::Intrinsic(Intrinsic::Native("ssl.SSLContext"))) => {
            return Ok(Type::Native(crate::netstd::NativeClass::SslContext));
        }
        Some(Binding::Intrinsic(Intrinsic::ZipFile)) => return Ok(Type::ZipFile),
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
        Some(Binding::Intrinsic(Intrinsic::ObjectRuntimeExport(
            name @ ("urllib.parse.DefragResult" | "urllib.parse.DefragResultBytes"),
        ))) => {
            graph.needs_object_runtime.set(true);
            return Err(invalid(&format!(
                "{name} requires native Python object operations"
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
    let nested = |expression: &ast::Expr| {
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
    match expression {
        ast::Expr::Name(name) => builtin_annotation(name.id.as_str())
            .ok_or_else(|| invalid("unsupported exact type annotation")),
        ast::Expr::NoneLiteral(_) => Ok(Type::None),
        ast::Expr::Subscript(value)
            if matches!(
                graph.resolve_type(module, &value.value),
                Some(Binding::RegisteredClass(_))
            ) =>
        {
            nested(&value.value)
        }
        ast::Expr::Subscript(value)
            if matches!(&*value.value, ast::Expr::Name(name) if name.id.as_str() == "type")
                && graph.resolve_type(module, &value.value).is_none() =>
        {
            let Type::Class(base) = nested(&value.slice)? else {
                return Err(invalid("type[T] requires a fixed record class"));
            };
            record_constructor_type(base, expression, graph, source, classes, types, alias_depth)
        }
        ast::Expr::Subscript(subscript)
            if matches!(
                graph.resolve_type(module, &subscript.value),
                Some(Binding::Intrinsic(
                    Intrinsic::Mapping | Intrinsic::TYPING_MAPPING
                ))
            ) =>
        {
            if let ast::Expr::Tuple(types) = &*subscript.slice
                && let [key, value] = types.elts.as_slice()
                && nested(key)? == Type::Str
                && nested(value)? == Type::ObjectValue
            {
                return Ok(Type::ReadOnlyObjectMapping);
            }
            Err(invalid(
                "read-only mapping annotations currently require Mapping[str, object]",
            ))
        }
        ast::Expr::Subscript(subscript)
            if let Some(Binding::Intrinsic(
                kind @ (Intrinsic::ContextVar | Intrinsic::ContextToken),
            )) = graph.resolve_type(module, &subscript.value) =>
        {
            let Type::ContextVar(id) = types.context_var(nested(&subscript.slice)?) else {
                unreachable!()
            };
            Ok(if kind == Intrinsic::ContextVar {
                Type::ContextVar(id)
            } else {
                Type::ContextToken(id)
            })
        }
        ast::Expr::Subscript(subscript)
            if graph.resolve_type(module, &subscript.value)
                == Some(Binding::Intrinsic(Intrinsic::Literal)) =>
        {
            literals::annotation(&subscript.slice, types, source).map_err(Into::into)
        }
        ast::Expr::Subscript(value)
            if graph.resolve_type(module, &value.value)
                == Some(Binding::Intrinsic(Intrinsic::AbstractSet))
                && nested(&value.slice)? == Type::Str =>
        {
            Ok(Type::StringKeys)
        }
        ast::Expr::Subscript(value)
            if let Some(Binding::Intrinsic(
                kind @ (Intrinsic::RegexPattern | Intrinsic::RegexMatch),
            )) = graph.resolve_type(module, &value.value) =>
        {
            if nested(&value.slice)? != Type::Str {
                return Err(invalid("regex annotations require str"));
            }
            Ok(if kind == Intrinsic::RegexPattern {
                Type::RegexPattern
            } else {
                Type::RegexMatch
            })
        }
        ast::Expr::Subscript(value)
            if graph.resolve_type(module, &value.value)
                == Some(Binding::Intrinsic(Intrinsic::Awaitable)) =>
        {
            Ok(types.coroutine(nested(&value.slice)?))
        }
        ast::Expr::Subscript(value)
            if matches!(
                graph.resolve_type(module, &value.value),
                Some(Binding::Intrinsic(Intrinsic::CompletedProcess))
            ) =>
        {
            let capture = match nested(&value.slice)? {
                Type::Str => crate::ir::ProcessCapture::TEXT,
                Type::Bytes => crate::ir::ProcessCapture::BYTES,
                _ => {
                    return Err(invalid("CompletedProcess requires str or bytes output"));
                }
            };
            Ok(Type::CompletedProcess(capture, None))
        }
        ast::Expr::Subscript(value)
            if matches!(
                graph.resolve_type(module, &value.value),
                Some(Binding::Intrinsic(Intrinsic::Callable))
            ) =>
        {
            // A callable's signature uses the storage of the functions it can hold.
            callable_annotation(
                types,
                &value.slice,
                |part| nested(part).map(|ty| dyn_values::storage(graph, ty)),
                invalid,
            )
        }
        ast::Expr::Subscript(value)
            if graph.resolve_type(module, &value.value)
                == Some(Binding::Intrinsic(Intrinsic::Optional)) =>
        {
            Ok(types.optional(nested(&value.slice)?))
        }
        ast::Expr::Subscript(value)
            if matches!(
                graph.resolve_type(module, &value.value),
                Some(Binding::Intrinsic(Intrinsic::Union))
            ) =>
        {
            let members = if let ast::Expr::Tuple(arguments) = &*value.slice {
                arguments
                    .elts
                    .iter()
                    .map(nested)
                    .collect::<StdResult<Vec<_>, _>>()?
            } else {
                vec![nested(&value.slice)?]
            };
            types.union(&members).ok_or_else(|| {
                invalid("finite unions support str | bytes and nullable exact types")
            })
        }
        ast::Expr::Subscript(value) => match &*value.value {
            item if matches!(
                graph.resolve(module, item),
                Some(Binding::Intrinsic(
                    Intrinsic::Iterable | Intrinsic::Iterator
                ))
            ) =>
            {
                let element = nested(&value.slice)?;
                if owner.is_some_and(|id| classes.definitions[id].dataclass.is_some())
                    && element == Type::Str
                    && graph.resolve(module, item) == Some(Binding::Intrinsic(Intrinsic::Iterable))
                {
                    Ok(Type::StringIterable)
                } else if graph.resolve(module, item) == Some(Binding::Intrinsic(Intrinsic::Iterator))
                {
                    // A one-shot iterator value is a suspended source generator.
                    Ok(types.generator(element))
                } else {
                    Ok(types.list(element))
                }
            }
            item if graph.resolve(module, item)
                == Some(Binding::Intrinsic(Intrinsic::NominalClass(
                    "collections.abc.Generator",
                ))) =>
            {
                let element = match &*value.slice {
                    ast::Expr::Tuple(arguments) if !arguments.elts.is_empty() => {
                        &arguments.elts[0]
                    }
                    element => element,
                };
                Ok(types.generator(nested(element)?))
            }
            item if graph.resolve_type(module, item)
                == Some(Binding::Intrinsic(Intrinsic::TYPING_IO)) =>
            {
                match nested(&value.slice)? {
                    Type::Str => Ok(Type::TextIO),
                    Type::Bytes => Ok(Type::BinaryIO),
                    _ => Err(invalid_at(&value.slice, "checked IO requires str or bytes")),
                }
            }
            item if graph.resolve_type(module, item)
                == Some(Binding::Intrinsic(Intrinsic::Deque)) =>
            {
                Ok(types.deque(nested(&value.slice)?))
            }
            item if graph.resolve_type(module, item)
                == Some(Binding::Intrinsic(Intrinsic::NominalClass("array.array"))) =>
            {
                match nested(&value.slice)? {
                    Type::Int => Ok(Type::Native(crate::netstd::NativeClass::IntArray)),
                    Type::Float => Ok(Type::Native(crate::netstd::NativeClass::FloatArray)),
                    _ => Err(invalid_at(
                        &value.slice,
                        "array requires an int or float element type",
                    )),
                }
            }
            item if graph.resolve_type(module, item)
                == Some(Binding::Intrinsic(Intrinsic::Counter)) =>
            {
                let key = nested(&value.slice)?;
                if !types.hashable_key(key) {
                    return Err(invalid_at(
                        &value.slice,
                        "Counter requires an immutable key type",
                    ));
                }
                Ok(types.counter(key))
            }
            item if graph.resolve_type(module, item)
                == Some(Binding::Intrinsic(Intrinsic::Final)) =>
            {
                nested(&value.slice)
            }
            ast::Expr::Name(name) if name.id == "list" => {
                let element = if graph.resolve_type(module, &value.slice)
                    == Some(Binding::Intrinsic(Intrinsic::Any))
                {
                    Type::ObjectValue
                } else {
                    nested(&value.slice)?
                };
                Ok(types.list(element))
            }
            ast::Expr::Name(name)
                if name.id == "frozenset" && nested(&value.slice)? == Type::Str =>
            {
                Ok(Type::FrozenStrings)
            }
            ast::Expr::Name(name) if name.id == "frozenset" => {
                let element = nested(&value.slice)?;
                if !types.hashable_key(element) {
                    return Err(invalid_at(
                        &value.slice,
                        "frozenset elements must be int, str, bytes, Path, or immutable scalar tuples",
                    ));
                }
                Ok(types.frozen_set(element))
            }
            ast::Expr::Name(name) if name.id == "set" => {
                let element = nested(&value.slice)?;
                if !types.hashable_key(element) {
                    return Err(invalid_at(
                        &value.slice,
                        "set elements must be int, str, bytes, Path, or immutable scalar tuples",
                    ));
                }
                Ok(types.set(element))
            }
            receiver
                if matches!(receiver, ast::Expr::Name(name) if name.id == "dict")
                    || matches!(
                        graph.resolve_type(module, receiver),
                        Some(Binding::Intrinsic(
                            Intrinsic::DefaultDict | Intrinsic::ChainMap | Intrinsic::OrderedDict
                        ))
                    ) =>
            {
                let ast::Expr::Tuple(arguments) = &*value.slice else {
                    return Err(invalid("dict requires key and value types"));
                };
                let [key, value] = arguments.elts.as_slice() else {
                    return Err(invalid("dict requires key and value types"));
                };
                let key_type = nested(key)?;
                if matches!(receiver, ast::Expr::Name(name) if name.id == "dict")
                    && key_type == Type::Str
                    && graph.resolve_type(module, value) == Some(Binding::Intrinsic(Intrinsic::Any))
                {
                    return Ok(Type::JsonObject);
                }
                if !types.hashable_key(key_type) {
                    return Err(invalid_at(
                        key,
                        "dictionary keys must be int, str, bytes, Path, or immutable scalar tuples",
                    ));
                }
                let value_type = nested(value)?;
                if graph.resolve_type(module, receiver)
                    == Some(Binding::Intrinsic(Intrinsic::ChainMap))
                {
                    return Ok(types.chainmap(key_type, value_type));
                }
                if graph.resolve_type(module, receiver)
                    == Some(Binding::Intrinsic(Intrinsic::DefaultDict))
                {
                    if types.element(value_type).is_none() {
                        return Err(invalid_at(value, "defaultdict requires a typed list value"));
                    }
                    Ok(types.default_list_dict(key_type, value_type))
                } else if graph.resolve_type(module, receiver)
                    == Some(Binding::Intrinsic(Intrinsic::OrderedDict))
                {
                    Ok(types.ordered_dict(key_type, value_type))
                } else {
                    Ok(types.dict(key_type, value_type))
                }
            }
            ast::Expr::Name(name) if name.id == "tuple" => {
                if let ast::Expr::Tuple(fields) = &*value.slice
                    && let [element, ast::Expr::EllipsisLiteral(_)] = fields.elts.as_slice()
                {
                    return Ok(types.var_tuple(nested(element)?));
                }
                let fields = if let ast::Expr::Tuple(fields) = &*value.slice {
                    fields
                        .elts
                        .iter()
                        .map(nested)
                        .collect::<StdResult<Vec<_>, _>>()?
                } else {
                    vec![nested(&value.slice)?]
                };
                Ok(types.tuple(fields))
            }
            receiver
                if annotations::typing_generic(graph.resolve_type(module, receiver)).is_some() =>
            {
                // `typing.List[T]` is the annotation `list[T]`, and so on for each alias.
                let builtin = annotations::typing_generic(graph.resolve_type(module, receiver))
                    .expect("guarded");
                let mut spelled = value.clone();
                spelled.value = Box::new(ast::Expr::Name(ast::ExprName {
                    node_index: ast::AtomicNodeIndex::NONE,
                    range: receiver.range(),
                    id: builtin.into(),
                    ctx: ast::ExprContext::Load,
                }));
                annotation_with_aliases(
                    &ast::Expr::Subscript(spelled),
                    graph,
                    (module, source),
                    classes,
                    types,
                    owner,
                    alias_depth + 1,
                )
            }
            _ => Err(invalid(
                "only list[T], dict[K, V], set[T], and fixed tuple[T, ...] are supported",
            )),
        },
        ast::Expr::BinOp(union) if union.op == ast::Operator::BitOr => {
            union_annotation(types, union, nested, || {
                invalid("finite unions support str | bytes and nullable exact types")
            })
        }
        _ => Err(invalid("unsupported type annotation")),
    }
}

/// Ruff replaces surrogate escapes with U+FFFD in its analysis AST. Reject those
/// source literals rather than silently compiling a different Python value.
pub(crate) fn check_string(value: &ast::ExprStringLiteral, source: &str) -> StdResult<(), String> {
    for part in value.value.iter() {
        check_string_literal(part, source)?;
    }
    Ok(())
}

/// Checks each adjacent literal with its own raw prefix and content range.
fn check_string_literal(value: &ast::StringLiteral, source: &str) -> StdResult<(), String> {
    if value.flags.prefix().is_raw() {
        Ok(())
    } else {
        check_string_escapes(value, value.content_range(), source)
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

/// The immediate consumer of a registered call. Recursive operands start with their own use.
enum ResultUse<'a> {
    Fixed,
    Python,
    Store(&'a str),
}

struct Checker<'a> {
    // During capture, keep boxed-only dependencies out of the fixed-layout requirements.
    boxed_calls: Option<HashSet<usize>>,
    frame: LexicalFrame,
    unhighlighted_call: Option<TextRange>,
    wrapper_link: std::cell::Cell<bool>,
    fixed_sites: Option<fixed_body_source::SourceSites>,
    /// After a layout refusal the outer fixed body can only be used with its source sites.
    placement_only: bool,
    // Keep checking the fixed ABI after a confirmed initializer refusal releases its IR.
    discard_unplaced: bool,
    // These reads exist only while validating a statically impossible isinstance arm.
    unevaluated_views: Vec<(usize, Type)>,
    /// A physical method checked for Python placement can bind its written operands.
    python_method_frame: bool,
    /// The graph keeps this physical function's declaration and first-party call edges.
    checked_call_contracts: bool,
    /// The explicit return operand contract of a function whose execution uses a Python result.
    registered_result_contract: Option<Type>,
    checking_declared_operand: bool,
    /// A live invocation can have a nonreturning declared target. Only an eager
    /// parent uses this fact when checking its next operand.
    last_nonreturning_frame_call: Option<TextRange>,
    /// An enclosing fixed checker will validate the final source statement before using this frame.
    fixed_checks_tail: bool,
    /// A result trial can finish its last statement even when the native result
    /// still needs inference. An earlier refusal must stop before checking siblings.
    python_result_tail: Option<TextSize>,
    /// Resolved operations from a fixed source that the live frame can still use.
    settled_attributes: Option<&'a mut HashMap<TextRange, FixedAttribute>>,
    nonreturning_functions: &'a HashSet<usize>,
    /// Locals in this body are bound in an existing Python activation.
    registered: Option<&'a registered::values::ModuleSource>,
    bound_function_imports: bool,
    checked_callback_effects: bool,
    /// First non-parameter slot of a solved-signature registered body, when being tried.
    registered_local_start: Option<usize>,
    /// `sum` calls placed where CPython's integer 0 for an empty float container
    /// cannot be told from 0.0, and the ones that relied on that.
    float_sum_sites: HashSet<TextRange>,
    float_sums_taken: HashSet<TextRange>,
    /// A comparison is being lowered again with its float sums admitted.
    float_sum_comparison: bool,
    /// An operation on a live parameter can require the Python binder during lowering.
    frame_arguments: FrameArguments,
    /// The first operation whose execution requires a different representation. All
    /// later source operations still see the facts from the ordinary checker.
    unrepresented: std::cell::RefCell<Option<Failure>>,
    // Native callees reached before the ordinary entry first needs a Python operation.
    record_entry_refusal: Option<&'a std::cell::Cell<Option<HashSet<usize>>>>,
    namespace_calls: HashSet<ruff_text_size::TextRange>,
    /// Stored short circuits whose selected value has immutable builtin truth.
    stable_selections: HashSet<TextRange>,
    module_namespace: assignments::ModuleNamespace,
    /// The actual namespace supplied to Python calls in the current lexical region.
    namespace: Option<usize>,
    namespace_bindings: HashMap<usize, registered::LocalBinding>,
    /// Doctest prompts share an exec-style namespace until the case ends.
    interactive_names: bool,
    positional_pack: Option<(String, usize)>,
    context_method: bool,
    /// The state at the entry of each enclosing manager that may suppress an exception.
    suppressed_exits: Vec<LocalState>,
    fixed_tuple: Option<fixed_tuples::Call>,
    generator_item: Option<Type>,
    asynchronous: bool,
    /// Capture only the outer sum of an assignment with a neighboring sum.
    zip_sum_rhs: Option<TextRange>,
    zip_sums: HashMap<usize, zip_sums::Sum>,
    source: &'a str,
    graph: &'a SourceGraph,
    module: ModuleId,
    functions: &'a HashMap<DefinitionId, Signature>,
    classes: &'a ClassInfo<'a>,
    types: &'a Types,
    helpers: &'a Helpers,
    globals: &'a ModuleValues,
    inference: Option<&'a inference::Inference>,
    inferred_returns: Option<Vec<Type>>,
    inferred_return_context: Option<Type>,
    return_declaration: Option<phase::TypeDeclaration>,
    /// An explicit return can still escape the enclosing cleanup.
    explicit_return: bool,
    discover_document_return: Option<Type>,
    comprehension_targets: HashSet<String>,
    comprehension_exports: Option<HashMap<String, usize>>,
    narrowed: assignments::Narrowed,
    /// The union annotation, as written, of each slot that holds a universal word
    /// with declared members.
    word_annotations: HashMap<usize, Arc<str>>,
    /// Fields the enclosing switches select on, each with the local that holds
    /// the field for the arms.
    member_fields: Vec<(TextRange, usize)>,
    /// The members the return annotation of this function declares, with the
    /// annotation as written.
    word_return: Option<(WordMembers, Arc<str>)>,
    /// Control left the current block at an import of a module that cannot be found.
    absent_import: bool,
    /// Narrowing keys of the module cells this body has tested or written.
    cell_keys: HashMap<usize, usize>,
    regex_guards: Vec<(usize, regex::CaptureLayout)>,
    present_subscripts: Vec<ruff_text_size::TextRange>,
    regex_locals: HashMap<usize, regex::CaptureLayout>,
    /// The groups of the known pattern behind each `finditer` call, by its range.
    finditer_layouts: HashMap<ruff_text_size::TextRange, regex::CaptureLayout>,
    /// Group dictionary locals whose complete set of reads resolves to capture slots.
    regex_fields: HashMap<usize, HashMap<String, usize>>,
    joined_lines: joined_lines::Plan,
    consuming_lists: consuming_lists::Plan,
    /// Stored fields known to be present at the current read, by receiver slot and field index.
    present_fields: Vec<(usize, usize)>,
    /// Field reads that a walk of the enclosing test proved present (`field_facts`).
    present_reads: Vec<TextRange>,
    caught_exceptions: Vec<CaughtException>,
    returns: Type,
    caller_frame_returns: Option<Box<assignments::Assigned>>,
    /// Inferred containers can acquire a new storage layout at an outermost plain assignment.
    inferred_containers: HashSet<usize>,
    /// Annotations constrain later assignments to the same lexical slot.
    declared_slots: HashMap<usize, TypeDeclaration>,
    /// Fixed formals without a source declaration, such as implicit receivers and stubs.
    fixed_formals: Vec<usize>,
    /// Fresh bindings mentioned only as targets of a non-returning RHS have no stored layout.
    unstored_targets: HashSet<usize>,
    /// Fresh annotated lists whose inner lists may come from a document.
    document_list_sites: HashMap<usize, u32>,
    nullable_assignments: HashMap<String, Type>,
    /// Guarded locals use a flag in a fixed frame and the binding itself in a Python frame.
    bound_flags: HashMap<String, Option<usize>>,
    omitted_assert_locals: HashMap<String, unbound_locals::Binding>,
    omitted_assert_free: HashMap<String, unbound_locals::Binding>,
    names: HashMap<String, usize>,
    local_functions: HashMap<String, local_functions::Binding>,
    local_classes: HashMap<String, local_classes::Binding>,
    locals: Vec<Type>,
    assigned: assignments::Assigned,
    calls: HashSet<usize>,
    class_reads: std::cell::RefCell<HashSet<DefinitionId>>,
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
    /// The class whose body holds the method being lowered.
    method_owner: Option<usize>,
    iterator_source: Option<TextRange>,
    super_initializer: Option<records::BaseInitializer>,
    exception_formatter: Option<bool>,
    initializing: bool,
}

impl<'a> Checker<'a> {
    /// Move the function and the dependencies established while checking its operations together.
    fn completed_body(
        mut self,
        params: Vec<usize>,
        body: Vec<Statement>,
        source: Option<FixedBodySource>,
        cannot_return: bool,
    ) -> CompletedBody {
        let needs_fixed_callee = !self.calls.is_empty();
        if let Some(boxed) = self.boxed_calls {
            self.calls.extend(boxed);
        }
        (
            LoweredBody {
                function: ir::Function {
                    params,
                    returns: self.returns,
                    locals: self.locals,
                    body,
                },
                facts: FunctionFacts {
                    needs_fixed_callee,
                    python_call_result: self.python_result_tail.is_some(),
                    cannot_return,
                    frame_arguments: self.frame_arguments,
                    wrapper_link: self.wrapper_link.get(),
                    source,
                    calls: self.calls,
                    class_reads: self.class_reads.into_inner(),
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
            unhighlighted_call: None,
            wrapper_link: Default::default(),
            fixed_sites: None,
            placement_only: false,
            discard_unplaced: false,
            unevaluated_views: Vec::new(),
            python_method_frame: false,
            checked_call_contracts: false,
            registered_result_contract: None,
            checking_declared_operand: false,
            last_nonreturning_frame_call: None,
            boxed_calls: None,
            fixed_checks_tail: false,
            python_result_tail: None,
            settled_attributes: None,
            nonreturning_functions: &classes.nonreturning_functions,
            registered: None,
            bound_function_imports: false,
            checked_callback_effects: false,
            registered_local_start: None,
            float_sum_sites: HashSet::new(),
            float_sums_taken: HashSet::new(),
            float_sum_comparison: false,
            frame_arguments: FrameArguments::Checked,
            unrepresented: Default::default(),
            record_entry_refusal: None,
            namespace_calls: HashSet::new(),
            stable_selections: HashSet::new(),
            module_namespace: Default::default(),
            namespace: None,
            namespace_bindings: HashMap::new(),
            interactive_names: false,
            positional_pack: None,
            zip_sum_rhs: None,
            asynchronous: false,
            context_method: false,
            suppressed_exits: Vec::new(),
            fixed_tuple: None,
            generator_item: None,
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
            return_declaration: None,
            explicit_return: false,
            discover_document_return: None,
            comprehension_targets: HashSet::new(),
            comprehension_exports: None,
            narrowed: assignments::Narrowed::new(),
            word_annotations: HashMap::new(),
            member_fields: Vec::new(),
            word_return: None,
            absent_import: false,
            cell_keys: HashMap::new(),
            regex_guards: Vec::new(),
            present_subscripts: Vec::new(),
            regex_locals: HashMap::new(),
            finditer_layouts: HashMap::new(),
            regex_fields: HashMap::new(),
            joined_lines: joined_lines::Plan::default(),
            consuming_lists: consuming_lists::Plan::default(),
            present_fields: Vec::new(),
            present_reads: Vec::new(),
            caught_exceptions: Vec::new(),
            returns: Type::None,
            caller_frame_returns: None,
            inferred_containers: HashSet::new(),
            declared_slots: HashMap::new(),
            fixed_formals: Vec::new(),
            unstored_targets: HashSet::new(),
            document_list_sites: HashMap::new(),
            nullable_assignments: HashMap::new(),
            bound_flags: HashMap::new(),
            omitted_assert_locals: HashMap::new(),
            omitted_assert_free: HashMap::new(),
            names: HashMap::new(),
            local_functions: HashMap::new(),
            local_classes: HashMap::new(),
            locals: Vec::new(),
            assigned: assignments::Assigned::default(),
            calls: HashSet::new(),
            class_reads: Default::default(),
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
            method_owner: None,
            iterator_source: None,
            super_initializer: None,
            exception_formatter: None,
            initializing: false,
        }
    }

    fn parameter_shadows_binding(&self, name: &str, ty: Type, bound: bool) -> bool {
        bound && ty == Type::PythonObject && !self.module_scope && self.names.contains_key(name)
            || self.mapping_class_import(name)
            || match self.graph.modules[self.module].bindings.get(name) {
                Some(Binding::Value(definition))
                    if self.graph.modules[definition.module]
                        .implicit_value_name(definition.statement)
                        .is_some() =>
                {
                    true
                }
                Some(Binding::Value(_) | Binding::ImportedValue(..) | Binding::TypeAlias(..)) => {
                    bound && !self.module_scope
                }
                Some(Binding::Definition(id)) => {
                    (bound || matches!(ty, Type::Callable(_))) && self.functions.contains_key(id)
                }
                _ => false,
            }
    }

    fn function_statements<'s>(&self, definition: &'s ast::StmtFunctionDef) -> &'s [ast::Stmt] {
        let header_owns_doc =
            self.registered.is_some() || self.fixed_sites.is_some() && !self.fault_enabled();
        function_text::executable_body(
            &definition.body,
            header_owns_doc && docstring_literal(&definition.body).is_some(),
        )
    }

    fn fixed_body_source(
        &mut self,
        definition: &ast::StmtFunctionDef,
        signature: &Signature,
        params: &[usize],
        source_statements: usize,
        body: &[Statement],
    ) -> Option<FixedBodySource> {
        let sites = self.fixed_sites.take()?;
        let method = match signature.method {
            Some(_) => Some(registered::physical_method(
                signature,
                definition,
                self.classes,
            )?),
            None => None,
        };
        let mut names = std::mem::take(&mut self.names);
        if let Some(receiver) = &self.class_receiver {
            // The native adapter passes the class in the first formal slot.
            // The Python binder owns the same formal under its written name.
            names.insert(receiver.clone(), *params.first()?);
        }
        sites.finish(
            source_statements,
            body,
            names,
            &self.locals,
            method,
            self.frame_arguments,
        )
    }

    /// Bind the declared parameter slots in native ABI order for inference and final lowering.
    fn bind_function_signature(
        &mut self,
        definition: &ast::StmtFunctionDef,
        signature: &Signature,
        mut bound: impl FnMut(usize),
    ) -> Result<(), String> {
        self.positional_pack = None;
        self.returns = signature.returns;
        self.asynchronous = signature.asynchronous;
        self.method_context(signature.method);
        self.context_method = self.classes.contexts.contains(&signature.id);
        self.generator_item = self
            .classes
            .producer_items
            .get(&signature.id)
            .or_else(|| self.classes.context_items.get(&signature.id))
            .copied();
        self.word_return = self
            .graph
            .word_return(signature.id)
            .map(|(members, annotation)| (members, Arc::from(annotation)));
        self.return_declaration = definition
            .returns
            .as_deref()
            .filter(|_| {
                self.generator_item.is_none()
                    && self.graph.modules[self.module].checks_source_contracts()
            })
            .map(|annotation| phase::TypeDeclaration {
                module: self.module,
                annotation: annotation.range(),
            });
        // The signature builder appends **kwargs after the ordinary parameters and *args.
        let parameters = closed_calls::parameters(&definition.parameters)
            .chain(definition.parameters.kwarg.as_deref());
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
        Ok(())
    }

    fn parameter_shadows_builtin(&self, name: &str) -> bool {
        RESERVED.contains(&name)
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
        parameter: &ast::Parameter,
        ty: Type,
        declaration: Option<TypeDeclaration>,
        default: Option<&Expr>,
    ) -> Result<usize, String> {
        let name = parameter.name().as_str();
        let slot = if self.initializing || self.parameter_shadows_builtin(name) {
            // The parameter shadows the module-level spelling for reads and calls.
            let slot = self.hidden(ty);
            self.names.insert(name.to_owned(), slot);
            self.shadowing_locals.insert(name.to_owned());
            slot
        } else {
            self.declare_binding(name, ty, parameter, true, default)?
        };
        self.assigned.insert(slot);
        if let Some(declaration) = declaration {
            self.bind_declared_type(slot, declaration);
        }
        if ty == Type::Dyn
            && let Some(annotation) = parameter.annotation()
            && let Some((members, written)) =
                self.graph.word_members(self.module, annotation.range())
        {
            self.narrowed.declare(slot, members);
            self.word_annotations.insert(slot, Arc::from(written));
        }
        Ok(slot)
    }

    fn bind_local_definition(
        &mut self,
        name: &ast::Identifier,
        value: Expr,
    ) -> Result<Statement, String> {
        let slot = self.declare(name.as_str(), Type::PythonObject, name)?;
        self.assigned_value(slot, &value);
        Ok(Statement::Assign(slot, value))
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
        let local = self.shadowing_locals.contains(name);
        let shadows = || {
            local
                || self.parameter_shadows_binding(name, ty, bound)
                || default.is_some_and(Expr::is_unrepresented)
        };
        if self.module_scope
            && self.graph.modules[self.module].bindings.get(name)
                == Some(&Binding::ConditionalValue)
        {
            return Err(self.scoped_builtin_error("conditional module binding", node));
        }
        if reserved(name) && !local
            || (self.graph.modules[self.module].bindings.get(name).is_some_and(|binding| {
                    !matches!(binding, Binding::Value(def) if self.graph.modules[def.module].implicit_value_name(def.statement).is_some())
                })
                && (self.module_scope
                    || !shadows()
                    || (self.block_depth != 0 && !self.names.contains_key(name))))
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
                && let Some(Binding::Definition(owner)) = self.graph.modules[self.module].bindings.get(name)
                && self.functions.get(owner).is_some_and(|signature| signature.returns == Type::PythonObject)
            {
                return Err(failure.classify(Kind::ScopedObject));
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
        if let Some(namespace) = self.namespace
            && self.comprehension_targets.contains(name)
        {
            self.namespace_bindings.insert(
                slot,
                registered::LocalBinding {
                    name: name.to_owned(),
                    namespace: Some(namespace),
                },
            );
        }
        Ok(slot)
    }

    /// A value read from where it is stored: a local, a field of one, or a
    /// narrowed optional of one. Reading it twice evaluates nothing twice.
    /// Freeze a set this expression just built into a `frozenset` of type `ty`.
    fn frozen(set: Expr, ty: Type) -> Expr {
        Expr {
            ty,
            kind: ExprKind::Builtin(Builtin::FreezeSet(true), vec![set]),
        }
    }

    /// `hash(value)` of a value without a `__hash__` of its own class.
    fn hash_builtin(&mut self, value: &Expr, call: &ast::ExprCall) -> Result<Expr, String> {
        if matches!(value.ty, Type::CmpKey(..)) {
            return Ok(self.cmp_key_hash(value.clone()));
        }
        if value.ty == Type::PythonObject && self.unshadowed_builtin(&call.func, "hash") {
            return Err(self.object_builtin_error_with_checked_calls("hash", call));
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
            _ => vec![value.clone()],
        };
        let builtin = match args[0].ty {
            Type::Int => Builtin::IntHash,
            Type::Deque(_) => {
                return Ok(calls::type_error(
                    Type::Int,
                    args,
                    "unhashable type: 'collections.deque'".into(),
                ));
            }
            Type::Str | Type::StrLiteral(_) => Builtin::HashStr,
            Type::Bytes => Builtin::HashBytes,
            Type::FrozenStrings => Builtin::HashFrozenStrings,
            ty if matches!(
                self.types.frozen_set_element(ty),
                Some(Type::Int | Type::Bytes)
            ) =>
            {
                Builtin::HashFrozenSet
            }
            ty if self.types.frozen_set_element(ty).is_some() => {
                return self.frozen_set_hash(args.into_iter().next().unwrap(), call);
            }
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
            ty if self.special_hashable_tuple(ty) => Builtin::HashRecord,
            _ => {
                return Err(error(
                    self.source,
                    call,
                    "hash requires a string, bytes, or a known frozen hash projection",
                ));
            }
        };
        Ok(Expr {
            ty: Type::Int,
            kind: ExprKind::Builtin(builtin, args),
        })
    }

    /// `hash` of a frozen set whose members hash through compiled code: tuples,
    /// classes with a `__hash__` and nested frozen sets. The mix is CPython's, so
    /// the result is CPython's whenever every member hash is.
    fn frozen_set_hash(&mut self, value: Expr, call: &ast::ExprCall) -> Result<Expr, String> {
        let source = self.hidden(value.ty);
        let state = self.hidden(Type::Int);
        let input = self.prepare_container(self.local(source), false, call, false)?;
        let mut body = vec![Statement::Assign(source, value)];
        body.extend(self.expand_items_after(
            Iteration::Prepared(input),
            call,
            vec![Statement::Assign(state, Expr::integer(0))],
            |checker, member| {
                let hash = match checker.special_builtin(
                    "hash",
                    std::slice::from_ref(&member),
                    call,
                )? {
                    Some(hash) => hash,
                    None => checker.hash_builtin(&member, call)?,
                };
                Ok(vec![Statement::Assign(
                    state,
                    Expr {
                        ty: Type::Int,
                        kind: ExprKind::Builtin(
                            Builtin::FrozenSetHashStep,
                            vec![checker.local(state), hash],
                        ),
                    },
                )])
            },
        )?);
        Ok(Expr {
            ty: Type::Int,
            kind: ExprKind::Scope {
                body,
                value: Box::new(Expr {
                    ty: Type::Int,
                    kind: ExprKind::Builtin(
                        Builtin::FrozenSetHashFinish,
                        vec![self.local(state), self.local(source)],
                    ),
                }),
                clear: vec![state, source],
            },
        })
    }

    /// `frozenset(x)` for a set, a tuple display or another collection of hashable
    /// members. The forms that build an immutable string set directly come first.
    fn frozen_set_from(
        &mut self,
        args: &[Expr],
        call: &ast::ExprCall,
    ) -> Result<Option<Expr>, String> {
        let [value] = args else {
            return Ok(None);
        };
        if self.types.frozen_set_element(value.ty).is_some() {
            return Ok(Some(value.clone()));
        }
        if let Some(element) = self.types.set_element(value.ty) {
            // Only a set no name refers to may be frozen in place.
            let fresh = matches!(
                &value.without_location().kind,
                ExprKind::Set { .. }
                    | ExprKind::Builtin(
                        Builtin::KeyUnion
                            | Builtin::KeyIntersection
                            | Builtin::KeyDifference
                            | Builtin::KeySet,
                        _
                    )
            );
            return Ok(Some(Expr {
                ty: self.types.frozen_set(element),
                kind: ExprKind::Builtin(Builtin::FreezeSet(fresh), vec![value.clone()]),
            }));
        }
        if let ExprKind::Tuple(items) = &value.kind
            && let Some(element) = items.first().map(|item| item.ty)
            && items.iter().all(|item| item.ty == element)
            && self.types.hashable_key(element)
        {
            let set = Expr {
                ty: self.types.set(element),
                kind: ExprKind::Set {
                    element,
                    values: items.clone(),
                },
            };
            return Ok(Some(Self::frozen(set, self.types.frozen_set(element))));
        }
        // A string contributes its characters.
        if matches!(
            value.ty,
            Type::ListInt | Type::List(_) | Type::VarTuple(_) | Type::Str | Type::StrLiteral(_)
        ) || self
            .types
            .homogeneous_tuple_element(value.ty)
            .is_some_and(|ty| self.types.hashable_key(ty))
        {
            let input = &call.arguments.args[0];
            let Ok(set) = self
                .prepare_container(value.clone(), false, input, false)
                .and_then(|items| self.collect_set(items, input))
            else {
                return Ok(None);
            };
            let Some(element) = self.types.set_element(set.ty) else {
                return Ok(None);
            };
            return Ok(Some(Self::frozen(set, self.types.frozen_set(element))));
        }
        Ok(None)
    }

    fn stored_place(expr: &Expr) -> bool {
        match &expr.without_location().kind {
            ExprKind::Local(_) => true,
            ExprKind::Unwrap(inner) | ExprKind::Field(inner, _) => Self::stored_place(inner),
            _ => false,
        }
    }

    /// The bytes a bytearray holds now; any other value as it is.
    fn held_bytes(value: Expr) -> Expr {
        if value.ty == Type::ByteArray {
            Expr {
                ty: Type::Bytes,
                kind: ExprKind::Builtin(Builtin::Bytes, vec![value]),
            }
        } else {
            value
        }
    }

    /// bytearray(source): an empty array extended with the evaluated source.
    fn bytearray_copy(&mut self, source: Expr) -> Expr {
        let input = self.hidden(source.ty);
        let output = self.hidden(Type::ByteArray);
        let fill = Expr {
            ty: Type::None,
            kind: ExprKind::Builtin(
                Builtin::ByteArrayExtend,
                vec![self.local(output), self.local(input)],
            ),
        };
        let empty = Expr {
            ty: Type::ByteArray,
            kind: ExprKind::Builtin(Builtin::ByteArrayNew, Vec::new()),
        };
        Expr {
            ty: Type::ByteArray,
            kind: ExprKind::Scope {
                body: vec![
                    Statement::Assign(input, source),
                    Statement::Assign(output, empty),
                    Statement::Expr(fill),
                ],
                value: Box::new(self.local(output)),
                clear: vec![input, output],
            },
        }
    }

    fn hidden(&mut self, ty: Type) -> usize {
        let slot = self.locals.len();
        self.locals.push(ty);
        slot
    }

    /// Order fixed tuples of different lengths, such as `sys.version_info >= (3, 11)`.
    /// With an equal common prefix the longer tuple is greater, so the comparison
    /// reduces to the prefixes with a strict or inclusive operator.
    fn unequal_tuple_order(&mut self, left: &Expr, right: &Expr, op: ast::CmpOp) -> Option<Expr> {
        use ast::CmpOp::{Gt, GtE, Lt, LtE};
        if !matches!((left.ty, right.ty), (Type::Tuple(_), Type::Tuple(_))) {
            return None;
        }
        let (a, b) = (self.types.fields(left.ty)?, self.types.fields(right.ty)?);
        let width = a.len().min(b.len());
        let prefix = a[..width].to_vec();
        if width == 0 || a.len() == b.len() || prefix != b[..width] {
            return None;
        }
        let ty = self.types.tuple(prefix.clone());
        let op = match (op, a.len() > b.len()) {
            (Gt | GtE, true) => GtE,
            (Lt | LtE, true) => Lt,
            (Lt | LtE, false) => LtE,
            (Gt | GtE, false) => Gt,
            _ => return None,
        };
        if !self.types.ordered_key(ty) {
            return None;
        }
        let mut body = Vec::with_capacity(2);
        let mut slots = Vec::with_capacity(2);
        let mut operands = Vec::with_capacity(2);
        for operand in [left, right] {
            let slot = self.hidden(operand.ty);
            body.push(Statement::Assign(slot, operand.clone()));
            slots.push(slot);
            operands.push(if operand.ty == ty {
                self.local(slot)
            } else {
                let fields = prefix
                    .iter()
                    .enumerate()
                    .map(|(index, &field)| Expr {
                        ty: field,
                        kind: ExprKind::Field(Box::new(self.local(slot)), index),
                    })
                    .collect();
                Expr {
                    ty,
                    kind: ExprKind::Tuple(fields),
                }
            });
        }
        Some(Expr {
            ty: Type::Bool,
            kind: ExprKind::Scope {
                body,
                value: Box::new(Expr {
                    ty: Type::Bool,
                    kind: ExprKind::Compare(operands, vec![op]),
                }),
                clear: slots,
            },
        })
    }

    /// Reads a hidden binding at its storage type, without source-level narrowing.
    fn local(&self, slot: usize) -> Expr {
        Expr::local(slot, self.locals[slot])
    }

    fn classified_error(&self, kind: Kind, node: &impl Ranged, message: &str) -> Failure {
        error(self.source, node, message).classify(kind)
    }

    fn expect(&self, expected: Type, actual: Type, node: &impl Ranged) -> Result<(), String> {
        if expected == actual || expected == Type::PythonObject {
            Ok(())
        } else if actual == Type::PythonObject {
            Err(self.classified_error(
                Kind::ScopedObject,
                node,
                "operand needs a runtime type check",
            ))
        } else {
            Err(Diagnostic::exact_type(
                self.source,
                node,
                self.type_name(expected),
                self.type_name(actual),
            )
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

    /// Updates an int or float field in place. A member selected from a union of
    /// classes has no source site of its own to record.
    fn augment_field(
        &mut self,
        assign: &ast::StmtAugAssign,
        target: &ast::ExprAttribute,
        receiver: Expr,
        statement: &ast::Stmt,
        record_site: bool,
    ) -> Result<Statement, String> {
        let (receiver, field, ty) = self.writable_field_value(target, receiver)?;
        if !matches!(ty, Type::Int | Type::Float) {
            return Err(error(
                self.source,
                target,
                "augmented fields require int or float storage",
            )
            .into());
        }
        let value = self.expr(&assign.value)?;
        let value = self.integer_operand(assign.op, value, ty);
        let (op, result) = self.binary_op(assign.op, ty, value.ty, statement)?;
        self.expect(ty, result, statement)?;
        // AugmentField keeps its old value implicit. Expose the checked integer
        // conversion in the RHS so effect analysis preserves OverflowError
        // through callers.
        let value = if ty == Type::Float && value.ty == Type::Int {
            Expr {
                ty: Type::Float,
                kind: ExprKind::Builtin(Builtin::Float(None), vec![value]),
            }
        } else {
            value
        };
        let mut field = ir::StoreField::Native(field);
        if record_site && let Some(sites) = &mut self.fixed_sites {
            sites.store_field(target, target.value.range(), &mut field, Some(op));
        }
        Ok(Statement::AugmentField(receiver, field, op, value))
    }

    fn writable_field_value(
        &self,
        attribute: &ast::ExprAttribute,
        receiver: Expr,
    ) -> Result<(Expr, usize, Type), String> {
        let receiver = Self::exception_record(receiver);
        if let Type::ModuleSpec(id) = receiver.ty {
            let (field, ty) = self.module_spec_field(id, attribute)?;
            return Ok((receiver, field, ty));
        }
        if let Type::Class(class) = receiver.ty {
            if self.native_mock(class) && attribute.attr.as_str() == "return_value" {
                return Err(
                    self.object_runtime_export("unittest.mock return value assignment", attribute)
                );
            }
            let declaration = &self.classes.declarations.definitions[class];
            if self.classes.parsers.namespace(class) {
                return Err(error(
                    self.source,
                    attribute,
                    "argparse namespace fields are read-only",
                ));
            }
            if declaration.fields.iter().any(|field| {
                field.name == attribute.attr.as_str()
                    && field.module != self.module
                    && self.graph.modules[field.module].is_bundled("uuid")
            }) {
                return Err(error(self.source, attribute, "UUID fields are read-only"));
            }
            if declaration
                .dataclass
                .as_ref()
                .is_some_and(|options| options.frozen)
                && !(self.initializing && self.class == Some(class))
            {
                return Err(error(
                    self.source,
                    attribute,
                    "frozen dataclass fields cannot be reassigned",
                ));
            }
            if self.classes.methods[class]
                .get(attribute.attr.as_str())
                .is_some_and(|signature| {
                    signature.method.unwrap().kind(self.classes.declarations)
                        == crate::classes::MethodKind::Property
                })
            {
                return Err(error(self.source, attribute, "properties are read-only"));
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

    fn boxed_set_method(
        &self,
        attribute: &ast::ExprAttribute,
        receiver: Option<Type>,
    ) -> Option<&'static str> {
        let operation = matches!(
            attribute.attr.as_str(),
            "__and__"
                | "__rand__"
                | "__or__"
                | "__ror__"
                | "__sub__"
                | "__rsub__"
                | "__xor__"
                | "__rxor__"
        );
        let name = match attribute.attr.as_str() {
            _ if operation => "set binary operator",
            "__iand__" | "__ior__" | "__isub__" | "__ixor__" => "set in-place operator",
            "union" => "set.union",
            "symmetric_difference" => "set.symmetric_difference",
            "difference_update" => "set.difference_update",
            "intersection_update" => "set.intersection_update",
            "symmetric_difference_update" => "set.symmetric_difference_update",
            "add" if self.unshadowed_builtin(&attribute.value, "set") => "set.add",
            "copy" => "set.copy",
            "issuperset" => "set.issuperset",
            "__iter__" => "set.__iter__",
            "__len__" => "set.__len__",
            "__class_getitem__" => "set.__class_getitem__",
            "clear" => "set.clear",
            "pop" => "set.pop",
            "remove" => "set.remove",
            "update" => "set.update",
            "isdisjoint" => "set.isdisjoint",
            "issubset" => "set.issubset",
            _ => return None,
        };
        if matches!(receiver, Some(Type::Set(_)))
            || self.unshadowed_builtin(&attribute.value, "set")
        {
            return Some(name);
        }
        if receiver == Some(Type::FrozenStrings)
            || self.unshadowed_builtin(&attribute.value, "frozenset")
        {
            return Some(match attribute.attr.as_str() {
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

    fn boxed_float_attribute(
        &self,
        attribute: &ast::ExprAttribute,
        receiver: Type,
    ) -> Option<&'static str> {
        if receiver != Type::Float && !self.unshadowed_builtin(&attribute.value, "float") {
            return None;
        }
        match attribute.attr.as_str() {
            "real" | "imag" => Some("float components"),
            "fromhex" => Some("float.fromhex"),
            "hex" => Some("float.hex"),
            _ => None,
        }
    }

    fn field_value(
        &self,
        attribute: &ast::ExprAttribute,
        receiver: Expr,
    ) -> Result<(Expr, usize, Type), String> {
        if let Some(method) = self.boxed_set_method(attribute, Some(receiver.ty)) {
            return Err(self.object_builtin_error(method, attribute));
        }
        if receiver.ty == Type::CodecInfo
            && matches!(
                attribute.attr.as_str(),
                "_is_text_encoding" | "incrementaldecoder" | "incrementalencoder"
            )
        {
            return Err(self.object_builtin_error(attribute.attr.as_str(), attribute));
        }
        if matches!(receiver.ty, Type::Coroutine(_)) && attribute.attr.as_str() == "cr_origin" {
            return Err(self.object_builtin_error("coroutine.cr_origin", attribute));
        }
        if let Some(name) = self.boxed_float_attribute(attribute, receiver.ty) {
            return Err(self.scoped_builtin_error(name, attribute));
        }
        if receiver.ty == Type::BinaryIO && matches!(attribute.attr.as_str(), "name" | "mode") {
            return Err(self.object_builtin_error("binary file metadata", attribute));
        }
        if attribute.attr.as_str() == "readinto"
            && matches!(receiver.ty, Type::BinaryIO | Type::BytesIO)
        {
            return Err(self.object_builtin_error("binary readinto", attribute));
        }
        if receiver.ty == Type::BytesIO && attribute.attr.as_str() == "getbuffer" {
            return Err(self.object_builtin_error("BytesIO.getbuffer", attribute));
        }
        if receiver.ty == Type::BinaryIO && attribute.attr.as_str() == "writelines" {
            return Err(self.object_builtin_error("binary writelines", attribute));
        }
        if let Type::Class(class) = receiver.ty
            && self.native_mock(class)
            && self.module
                != self.classes.declarations.definitions[class]
                    .definition
                    .module
            && matches!(attribute.attr.as_str(), "_node" | "_nodes")
        {
            return Err(error(
                self.source,
                attribute,
                "private native mock storage is not a Python attribute",
            ));
        }
        let receiver = if let Type::Class(class) = receiver.ty
            && self.native_mock(class)
            && Self::mock_state_member(attribute.attr.as_str())
        {
            self.mock_node(receiver, class)
        } else {
            receiver
        };
        let Type::Class(class) = receiver.ty else {
            if attribute.ctx == ast::ExprContext::Store
                && let Some(Binding::Module(owner)) = self.resolve(&attribute.value)
                && self.graph.modules[owner].is_program_source()
            {
                // All importers must observe the write to the same live namespace.
                return Err(self.scoped_builtin_error("a module attribute write", attribute));
            }
            return Err(error(
                self.source,
                attribute,
                "field access requires a fixed class instance",
            ));
        };
        let (field, ty) = self
            .declared_field(class, attribute.attr.as_str())
            .ok_or_else(|| {
                let record = &self.classes.declarations.definitions[class];
                if attribute.ctx == ast::ExprContext::Store
                    && record.fields.is_empty()
                    && record.node.arguments.is_none()
                    && record.node.decorator_list.is_empty()
                    && self.graph.modules[record.definition.module].is_program_source()
                {
                    return self.scoped_builtin_error("an instance dictionary write", attribute);
                }
                self.missing_class_member(
                    class,
                    attribute.attr.as_str(),
                    attribute,
                    "unknown field; dynamic attributes and first-class methods are unsupported",
                )
            })?;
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
        matches!((from, to), (Type::Class(child), Type::Class(parent)) if self.classes.parsers.child_of(child, parent) || (child != parent && self.classes.declarations.views_as(child, parent)))
    }

    /// Optional and finite-union promotions are explicit; containers stay invariant.
    /// `coerce` (in `dyn_values`) adds the conversions of the universal word around this.
    fn coerce_static(
        &self,
        value: Expr,
        expected: Type,
        node: &impl Ranged,
    ) -> Result<Expr, String> {
        self.keep_module_list_layout(&value);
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
        // PythonObject describes the selected binder's storage, never an annotation.
        // The operand retains its checked type while the registered call supplies a handle.
        if expected == Type::PythonObject || value.ty == Type::PythonObject {
            return match self.expect(expected, value.ty, node) {
                Ok(()) => Ok(value),
                Err(failure) if self.missing_operation(&failure) => Ok(Expr {
                    ty: expected,
                    ..Expr::unrepresented()
                }),
                Err(failure) => Err(failure),
            };
        }
        if value.ty == Type::FunctionRef && matches!(expected, Type::Callable(_)) {
            return Ok(typing::typed_function(value, expected));
        }
        if matches!(expected, Type::Document(_))
            || matches!(value.ty, Type::Document(_)) && expected == Type::Str
        {
            return self.document_coerce(value, expected, node);
        }
        if value.ty == Type::FrozenStrings && expected == Type::StringKeys {
            return Ok(Expr {
                ty: expected,
                kind: ExprKind::Builtin(Builtin::RecordView, vec![value]),
            });
        }
        if value.ty == expected {
            return Ok(value);
        }
        // A union of classes is the record pointer itself. Entering it, widening
        // it or viewing it through a common base changes only the static type.
        {
            let source = self.types.payload(value.ty).unwrap_or(value.ty);
            let target = self.types.payload(expected).unwrap_or(expected);
            if (self.types.is_record_union(source) || self.types.is_record_union(target))
                && (source == value.ty) == (target == expected)
                && self.types.record_subtype(source, target)
            {
                return Ok(Expr {
                    ty: expected,
                    kind: ExprKind::Builtin(Builtin::RecordView, vec![value]),
                });
            }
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
        if let (Some(source), Some(target)) =
            (self.types.members(value.ty), self.types.members(expected))
            && source.iter().all(|member| target.contains(member))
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
                Some(Type::CodecWriter | Type::StringIO | Type::TextIO)
            )
        {
            // Optional stream handles share a zero None word and the same rooted object payload.
            return Ok(Expr {
                ty: expected,
                kind: ExprKind::Builtin(Builtin::RecordView, vec![value]),
            });
        }
        if matches!(value.ty, Type::CodecWriter | Type::StringIO | Type::TextIO)
            && self.types.payload(expected).unwrap_or(expected) == Type::TextOutput
        {
            let stream = Expr {
                ty: Type::TextOutput,
                kind: ExprKind::Builtin(Builtin::RecordView, vec![value]),
            };
            return self.coerce(stream, expected, node);
        }
        if value.ty == Type::StringIO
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
        if self.types.is_plain_tuple(value.ty)
            && let Some(item) = self.types.sequence_union_element(expected)
        {
            let tuple = self.coerce(value, self.types.var_tuple(item), node)?;
            return self.coerce(tuple, expected, node);
        }
        if let Some(element) = self.types.var_tuple_element(expected)
            && self
                .types
                .fields(value.ty)
                .is_some_and(|fields| fields.iter().all(|&ty| ty == element))
        {
            return Ok(Expr {
                ty: expected,
                kind: ExprKind::Builtin(Builtin::RecordView, vec![value]),
            });
        }
        if expected == Type::ObjectValue {
            if self.object_value_supported(value.ty) {
                return Ok(value.into_object_value());
            }
            // Every value satisfies object, even when the fixed view cannot carry it.
            return Err(self.classified_error(
                Kind::ScopedObject,
                node,
                "operand requires a Python object",
            ));
        }
        if (expected == Type::ReadOnlyObjectMapping
            || self.types.payload(expected) == Some(Type::ReadOnlyObjectMapping))
            && let Some((Type::Str, field)) = self.types.mapping(value.ty)
            && !self.types.is_counter(value.ty)
            && !self.types.is_default_list_dict(value.ty)
            && (field == Type::ObjectValue || self.boxable_value(field))
        {
            let view = Expr {
                ty: Type::ReadOnlyObjectMapping,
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
        if self.record_upcast(value.ty, expected) {
            return Ok(Expr {
                ty: expected,
                kind: ExprKind::Builtin(Builtin::RecordView, vec![value]),
            });
        }
        let target = self.types.payload(expected).unwrap_or(expected);
        if value.ty == Type::JsonRoot && expected == Type::JsonValue {
            return Err(self.scoped_builtin_error("JSON document insertion", node));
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
        if (self.types.is_default_list_dict(value.ty)
            || self.types.is_counter(value.ty)
            || self.types.is_ordered_dict(value.ty))
            && !self.types.is_default_list_dict(expected)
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
        if literals::accepts(self.types, expected, &value) {
            return Ok(literals::view(value, expected));
        }
        let payload = self.types.payload(value.ty).unwrap_or(value.ty);
        if matches!(payload, Type::StrLiteral(_))
            && self
                .types
                .members(self.types.payload(expected).unwrap_or(expected))
                .is_some_and(|members| members.contains(&Type::Str))
        {
            let string = if value.ty == payload {
                Type::Str
            } else {
                self.types.optional(Type::Str)
            };
            return self.coerce(literals::view(value, string), expected, node);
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
        // Tagged spelling unions share the same representation for each member.
        if let (Some(actual), Some(target)) =
            (self.types.members(value.ty), self.types.members(expected))
            && actual
                .iter()
                .all(|ty| matches!(ty, Type::Str | Type::Bytes | Type::Path) && target.contains(ty))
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
        site: &ast::Expr,
    ) -> Result<Expr, String> {
        if self.types.is_len_argument(expected) {
            self.pack_len_value(value, site)
        } else if self.types.is_callback_argument(expected) {
            self.pack_callback_value(value, site, expected)
        } else {
            self.coerce(value, expected, site)
        }
    }

    /// Context determines empty literals and optional elements at storage boundaries.
    fn expr_expected(&mut self, expression: &ast::Expr, expected: Type) -> Result<Expr, String> {
        self.expr_expected_from(expression, expected, None)
    }

    fn expr_expected_from(
        &mut self,
        expression: &ast::Expr,
        expected: Type,
        declaration: Option<TypeDeclaration>,
    ) -> Result<Expr, String> {
        self.expr_in_context(
            expression,
            expected,
            |_, _| false,
            Self::coerce,
            declaration,
        )
    }

    /// Only a concrete, successfully checked value can refine a ty diagnostic.
    fn native_type_proof(&self, value: &Expr, expected: Type) -> bool {
        self.inference.is_none()
            && !value.is_unrepresented()
            && self.unrepresented.borrow().is_none()
            && !matches!(expected, Type::PythonObject | Type::ObjectValue)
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
        source: &ast::Expr,
        expected: Type,
        declaration: TypeDeclaration,
        annotation: &ast::Expr,
        new_frame_local: bool,
    ) -> Result<Expr, String> {
        if self.assigned.has_frame_writes
            && let ast::Expr::If(choice) = source
        {
            return self.conditional_with(choice, false, |checker, arm| {
                checker.annotated_local_value(
                    arm,
                    expected,
                    declaration,
                    annotation,
                    new_frame_local,
                )
            });
        }
        let checked = self.with_declared_operand(|checker| {
            checker.expr_in_context(
                source,
                expected,
                |_, actual| new_frame_local && actual == Type::PythonObject,
                |checker, value, expected, site| {
                    if let Some(ValueSource::FrameBinding(written)) = checker.value_source(&value)
                        && (value.ty == expected
                            || written
                                .iter()
                                .any(|&(_, ty)| ty == expected || ty == Type::PythonObject))
                        && expected.builtin_scalar_name().is_some()
                        && checker
                            .graph
                            .session
                            .operand_types(checker.module)
                            .local_scalar_annotation(annotation)
                            == Some(expected)
                    {
                        let checked = registered::checked_local_scalar(Some(expected), value);
                        checker
                            .graph
                            .checked_frame_scalar_store(checker.module, site.range());
                        return Ok(Expr {
                            ty: expected,
                            ..checked
                        });
                    }
                    checker.coerce_supplied_result(value, expected, site)
                },
                Some(declaration),
            )
        });
        if self.registered_result_contract.is_some()
            && self.types.is_display_container(expected)
            && match &checked {
                Ok(value) => value.checked_operand_type() == Type::PythonObject,
                Err(Failure::Diagnostic(diagnostic)) => diagnostic.kind == Kind::ExactType,
                Err(_) => false,
            }
        {
            return Err(self.classified_error(
                Kind::ScopedObject,
                source,
                "the annotated collection requires its fixed source layout",
            ));
        }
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
        expression: &ast::Expr,
        expected: Type,
        alternative: Option<Type>,
    ) -> Result<Expr, String> {
        self.expr_expected_if(expression, expected, |_, ty| alternative == Some(ty))
    }

    /// Preserve a permitted alternative for a caller that supplies its own conversion.
    fn expr_expected_if(
        &mut self,
        expression: &ast::Expr,
        expected: Type,
        alternative: impl Fn(&Self, Type) -> bool,
    ) -> Result<Expr, String> {
        self.expr_in_context(expression, expected, alternative, Self::coerce, None)
    }

    /// Lower operands normally and let the destination check the resulting value.
    fn expr_in_context(
        &mut self,
        expression: &ast::Expr,
        expected: Type,
        alternative: impl Fn(&Self, Type) -> bool,
        coerce: impl Fn(&Self, Expr, Type, &ast::Expr) -> Result<Expr, String>,
        declaration: Option<TypeDeclaration>,
    ) -> Result<Expr, String> {
        self.expr_in_context_for(
            expression,
            expected,
            alternative,
            |checker, value, ty, site| coerce(checker, value, ty, site),
            declaration,
            ResultUse::Fixed,
        )
    }

    fn expr_in_context_for(
        &mut self,
        expression: &ast::Expr,
        expected: Type,
        alternative: impl Fn(&Self, Type) -> bool,
        coerce: impl Fn(&mut Self, Expr, Type, &ast::Expr) -> Result<Expr, String>,
        declaration: Option<TypeDeclaration>,
        result: ResultUse<'_>,
    ) -> Result<Expr, String> {
        if expected != Type::Dyn {
            return self.expr_in_context_fixed(
                expression,
                expected,
                alternative,
                coerce,
                declaration,
                result,
            );
        }
        // The operand is lowered in the context an `object` slot always had, so
        // displays and literals keep their layouts. Every value has a universal
        // word, including those the boxed view declines, so that conversion waits
        // for the destination.
        let value = self.expr_in_context_fixed(
            expression,
            Type::ObjectValue,
            &alternative,
            |checker: &mut Self, value: Expr, ty: Type, site: &ast::Expr| {
                if ty == Type::ObjectValue {
                    Ok(value)
                } else {
                    coerce(checker, value, ty, site)
                }
            },
            declaration,
            result,
        )?;
        if value.ty != Type::ObjectValue && alternative(self, value.ty) {
            return Ok(value);
        }
        coerce(self, value, expected, expression)
            .map_err(|e| e.expected_from(declaration, expression.range()))
    }

    fn expr_in_context_fixed(
        &mut self,
        expression: &ast::Expr,
        expected: Type,
        alternative: impl Fn(&Self, Type) -> bool,
        coerce: impl Fn(&mut Self, Expr, Type, &ast::Expr) -> Result<Expr, String>,
        declaration: Option<TypeDeclaration>,
        result: ResultUse<'_>,
    ) -> Result<Expr, String> {
        let coerce = |checker: &mut Self, value, ty, site: &ast::Expr| {
            coerce(checker, value, ty, site).map_err(|e| e.expected_from(declaration, site.range()))
        };
        let mut concrete = self.types.payload(expected).unwrap_or(expected);
        // A Python frame can use a declared collection type to check its operands
        // while keeping the resulting container in Python storage.
        let declared_collection = (self.checking_declared_operand
            && self.registered_result_contract.is_some())
            && self.types.is_display_container(expected);
        if self.registered.is_some()
            && !declared_collection
            && !(matches!(expression, ast::Expr::List(list) if list.elts.is_empty() || self.checked_call_contracts)
                && self.types.element(concrete).is_some())
        {
            let concrete_display = match expression {
                ast::Expr::List(_) => self.types.element(concrete).is_some(),
                ast::Expr::Tuple(_) => self.types.fields(concrete).is_some(),
                ast::Expr::Set(_) => self.types.set_element(concrete).is_some(),
                _ => false,
            };
            let value = if concrete_display {
                self.fixed_expr(expression)?
            } else {
                self.expr_for(expression, result)?
            };
            return if alternative(self, value.ty) {
                Ok(value)
            } else {
                coerce(self, value, expected, expression)
            };
        }
        if matches!(expected, Type::ContextVar(_))
            && let ast::Expr::Call(call) = expression
            && self.resolve(&call.func) == Some(Binding::Intrinsic(Intrinsic::ContextVar))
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
        if let ast::Expr::Attribute(attr) = expression
            && let ast::Expr::Name(owner) = &*attr.value
            && self
                .names
                .get(owner.id.as_str())
                .is_some_and(|&slot| self.locals[slot] == Type::LogRecord)
            && matches!(
                self.types.payload(expected).unwrap_or(expected),
                Type::Str | Type::Int | Type::Float | Type::Bool | Type::Bytes | Type::None
            )
        {
            let record = self.expr(&attr.value)?;
            return Ok(logging_records::op(
                ir::LogRecordOperation::Read,
                expected,
                vec![record, unpacking::string(attr.attr.as_str())],
            ));
        }
        if expected == Type::JsonObject
            && matches!(expression, ast::Expr::Dict(_))
            && documents::constant(expression)
        {
            let doc = self.document_literal(expression, documents::MAP)?.unwrap();
            return Ok(documents::op(
                ir::DocumentOp::FreezeMap,
                expected,
                vec![doc],
            ));
        }
        if expected == Type::JsonObject
            && !self.graph.strict()
            && let ast::Expr::Dict(dict) = expression
            && dict
                .items
                .iter()
                .all(|item| matches!(item.key, Some(ast::Expr::StringLiteral(_))))
        {
            let doc = self.computed_document_map(dict)?;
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
        if expected == Type::BuiltinClass
            && let Some(class) = self.class_reference(expression)
        {
            return Ok(self.record_class_object(class));
        }
        if self.types.constructor_base(concrete).is_none() {
            self.reject_class_receiver_value(expression)?;
        }
        if self.registered.is_none()
            && self.types.element(expected) == Some(Type::Str)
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
        if let ast::Expr::Call(call) = expression
            && let Some(arguments) = call.arguments.args.split_first()
            && self.is_defaultdict_constructor(&call.func)
            && let Some(raised) = self.defaultdict_factory_error(call, arguments, expected)?
        {
            return Ok(raised);
        }
        if let ast::Expr::Call(call) = expression
            && let Some(shape) = self.types.mapping(concrete)
            && concrete == self.types.dict(shape.0, shape.1)
            && let Some(result) = self.copied_factory_mapping(call, shape)?
        {
            return coerce(self, result, expected, expression);
        }
        if let ast::Expr::Call(call) = expression
            && let Some(shape) = self.types.mapping(concrete)
            && let Some(result) = self.fromkeys_call(call, Some(shape))?
        {
            return coerce(self, result, expected, expression);
        }
        if concrete == Type::StringIterable && matches!(expression, ast::Expr::List(_)) {
            concrete = self.types.list(Type::Str);
        }
        if matches!(expression, ast::Expr::List(_))
            && let Some(members) = self.types.members(concrete)
        {
            let mut lists = members
                .into_iter()
                .filter(|&ty| self.types.element(ty).is_some());
            if let (Some(list), None) = (lists.next(), lists.next()) {
                concrete = list;
            }
        }
        if matches!(concrete, Type::Callable(_)) {
            if let Some(base) = self.types.constructor_base(concrete) {
                let value = if let Some(class) = self.class_reference(expression) {
                    self.record_constructor_value(class, base, concrete, expression)?
                } else {
                    self.expr(expression)?
                };
                if value.ty != concrete {
                    return Err(error(
                        self.source,
                        expression,
                        "expected a compatible record class constructor",
                    ));
                }
                return coerce(self, value, expected, expression);
            }
            let binding = self.resolve(expression);
            if binding == Some(Binding::Intrinsic(Intrinsic::JsonLoads)) {
                let value = self.json_load_callable(None, Some(concrete), expression)?;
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
                let value = self.callable_value(signature, None, Some(concrete), expression)?;
                let value = coerce(self, value, expected, expression)?;
                if let Some(sites) = self
                    .fixed_sites
                    .as_mut()
                    .map(|sites| &mut sites.attributes)
                    .or(self.settled_attributes.as_deref_mut())
                    && let Some(name) = expression.as_name_expr()
                    && self.namespace.is_none()
                    && !self.names.contains_key(name.id.as_str())
                {
                    // The native callable carries a definition ID. The Python frame
                    // loads the written name after evaluating the preceding arguments.
                    sites.insert(name.range(), FixedAttribute::ModuleName(name.id.clone()));
                }
                return Ok(value);
            }
            if let ast::Expr::Attribute(attribute) = expression
                && self.resolve(expression).is_none()
            {
                if let Some(class) = self.class_reference(&attribute.value) {
                    let value = self.class_attribute(attribute, class, None, Some(concrete))?;
                    return coerce(self, value, expected, expression);
                }
                let receiver = Self::weak_target(self.expr(&attribute.value)?);
                if let Some(wrapped) = self.callable_attribute(&receiver, attribute)? {
                    return self.coerce(wrapped, expected, expression);
                }
                if receiver.ty == Type::JsonDecoder && attribute.attr.as_str() == "decode" {
                    let value =
                        self.json_load_callable(Some(receiver), Some(concrete), expression)?;
                    return coerce(self, value, expected, expression);
                }
                if let Some(element) = self.types.deque_element(receiver.ty) {
                    let value = self.deque_attribute(attribute, receiver, element)?;
                    return coerce(self, value, expected, expression);
                }
                if let Some(field) = self.partial_attribute(&receiver, attribute.attr.as_str()) {
                    return self.coerce(field, expected, expression);
                }
                // A callable stored in a field is an ordinary value read below.
                let stored = matches!(receiver.ty, Type::Class(class)
                    if self.declared_field(class, attribute.attr.as_str()).is_some()
                        && !self.classes.methods[class].contains_key(attribute.attr.as_str()));
                if !stored {
                    if let Type::Class(class)
                    | Type::IntEnum(class)
                    | Type::StrEnum(class)
                    | Type::Enum(class) = receiver.ty
                    {
                        let value = self.class_attribute(
                            attribute,
                            class,
                            Some(receiver),
                            Some(concrete),
                        )?;
                        return coerce(self, value, expected, expression);
                    }
                    return Err(error(
                        self.source,
                        expression,
                        "expected a fixed bound method",
                    ));
                }
            }
        }
        let value = match expression {
            ast::Expr::Dict(dict) if concrete == Type::PythonObject && dict.items.is_empty() => {
                self.require_registered_operation(expression)?;
                Expr::unrepresented()
            }
            ast::Expr::Dict(dict) if concrete == Type::ReadOnlyObjectMapping => {
                let value = self.dictionary(dict, Some((Type::Str, Type::ObjectValue)), None)?;
                self.coerce(value, concrete, expression)?
            }
            ast::Expr::Lambda(lambda) if concrete == Type::PythonObject => {
                self.lambda_value(lambda, None, None)?
            }
            ast::Expr::Lambda(lambda) => {
                let (params, returns) = self.types.signature(concrete).ok_or_else(|| {
                    error(
                        self.source,
                        lambda,
                        "a lambda requires an exact Callable context",
                    )
                })?;
                self.lambda_value(lambda, Some(params), Some(returns))?
            }
            ast::Expr::Named(named) => self.with_expression_site(expression, |checker| {
                checker.named_expression(named, Some(expected))
            })?,
            ast::Expr::If(value) => self.conditional(value, Some(expected), declaration)?,
            ast::Expr::BoolOp(value) => self.boolean_value(value, Some(expected))?,
            ast::Expr::Subscript(subscript)
                if matches!(&*subscript.slice, ast::Expr::Slice(_))
                    && (matches!(concrete, Type::Str | Type::Bytes)
                        || self.types.element(concrete).is_some()) =>
            {
                self.with_expression_site(expression, |checker| {
                    let receiver = checker.expr_expected(&subscript.value, concrete)?;
                    let slice = subscript.slice.as_slice_expr().expect("checked slice");
                    checker.slice(receiver, slice, subscript.range())
                })?
            }
            ast::Expr::ListComp(_) | ast::Expr::DictComp(_) | ast::Expr::SetComp(_) => {
                self.comprehension(expression, Some(concrete))?
            }
            ast::Expr::Dict(dict) if self.types.mapping(concrete).is_some() => self
                .with_expression_site(expression, |checker| {
                    checker.dictionary(dict, checker.types.mapping(concrete), declaration)
                })?,
            ast::Expr::Set(set) if self.types.set_element(concrete).is_some() => {
                self.set_literal(set, self.types.set_element(concrete), declaration)?
            }
            ast::Expr::Call(call)
                if self.types.element(concrete).is_some()
                    && (self.unshadowed_builtin(&call.func, "list")
                        || self.unshadowed_builtin(&call.func, "sorted")) =>
            {
                if matches!(&*call.func, ast::Expr::Name(name) if name.id == "sorted") {
                    self.sorted_call(call, self.types.element(concrete))?
                } else {
                    self.list_call(call, self.types.element(concrete))?
                }
            }
            ast::Expr::Attribute(attr)
                if attr.attr.as_str() == "maps"
                    && let Some(dict) = self.types.element(concrete)
                    && let Some((key, value)) = self.types.mapping(dict)
                    && self.types.dict(key, value) == dict
                    && let ast::Expr::Call(call) = &*attr.value
                    && self.resolve(&call.func)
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
            ast::Expr::Call(call)
                if let Some(value) = self.contextual_collection(call, concrete)? =>
            {
                value
            }
            ast::Expr::Call(call)
                if let Some((key, value)) = self.types.mapping(concrete)
                    && self.is_defaultdict_constructor(&call.func) =>
            {
                if self.types.element(value).is_none()
                    || !matches!(call.arguments.args.as_slice(), [factory @ ast::Expr::Name(name)]
                        if name.id == "list" && !self.names.contains_key("list") && self.resolve(factory).is_none())
                    || !call.arguments.keywords.is_empty()
                {
                    return Err(error(
                        self.source,
                        call,
                        "only defaultdict(list) with a typed list value is supported",
                    ));
                }
                Expr {
                    ty: self.types.default_list_dict(key, value),
                    kind: ExprKind::Builtin(Builtin::DefaultListDict, Vec::new()),
                }
            }
            ast::Expr::Call(call)
                if self.types.mapping(concrete).is_some()
                    && self.unshadowed_builtin(&call.func, "dict") =>
            {
                self.dict_constructor(call, self.types.mapping(concrete))?
            }
            // `frozenset()` and `frozenset({a, b})` where the context names the member type.
            ast::Expr::Call(call)
                if let Some(element) = self.types.frozen_set_element(concrete)
                    && self.unshadowed_builtin(&call.func, "frozenset")
                    && call.arguments.keywords.is_empty()
                    && (call.arguments.args.is_empty()
                        || element != Type::Str
                            && matches!(
                                call.arguments.args.as_ref(),
                                [ast::Expr::Set(display)]
                                    if !display.elts.iter().any(ast::Expr::is_starred_expr)
                            )) =>
            {
                let set = match call.arguments.args.as_ref() {
                    [ast::Expr::Set(display)] => {
                        self.set_literal(display, Some(element), declaration)?
                    }
                    _ => Expr {
                        ty: self.types.set(element),
                        kind: ExprKind::Set {
                            element,
                            values: Vec::new(),
                        },
                    },
                };
                Self::frozen(set, concrete)
            }
            ast::Expr::Call(call)
                if let Some(element) = self.types.set_element(concrete)
                    && matches!(&*call.func, ast::Expr::Name(name) if name.id == "set")
                    && call.arguments.args.is_empty()
                    && call.arguments.keywords.is_empty() =>
            {
                Expr {
                    ty: concrete,
                    kind: ExprKind::Set {
                        element,
                        values: Vec::new(),
                    },
                }
            }
            ast::Expr::List(list) if let Some(element) = self.types.element(concrete) => {
                if list
                    .elts
                    .iter()
                    .any(|value| matches!(value, ast::Expr::Starred(_)))
                {
                    return self
                        .expanded_sequence(&list.elts, Some(element), false, list)
                        .and_then(|value| coerce(self, value, expected, expression));
                }
                self.contextual_display(
                    expression,
                    concrete,
                    &list.elts,
                    std::iter::repeat(element),
                    declaration,
                    ExprKind::List,
                )?
            }
            // Each element of a variadic tuple of unions is stored as that union,
            // whichever member the literal writes.
            ast::Expr::Tuple(tuple)
                if let Some(element) = self.types.var_tuple_element(concrete)
                    && !tuple.elts.is_empty()
                    && !tuple
                        .elts
                        .iter()
                        .any(|v| matches!(v, ast::Expr::Starred(_)))
                    && (self.types.payload(element).is_some()
                        || self.types.members(element).is_some()) =>
            {
                let fixed = self.types.tuple(vec![element; tuple.elts.len()]);
                let value = self.contextual_display(
                    expression,
                    fixed,
                    &tuple.elts,
                    std::iter::repeat(element),
                    declaration,
                    ExprKind::Tuple,
                )?;
                return coerce(self, value, expected, expression);
            }
            ast::Expr::Tuple(tuple) if let Some(fields) = self.types.fields(concrete) => {
                if tuple
                    .elts
                    .iter()
                    .any(|v| matches!(v, ast::Expr::Starred(_)))
                {
                    let value = self.expanded_tuple(tuple, Some(&fields))?;
                    return coerce(self, value, expected, expression);
                }
                if tuple.elts.len() != fields.len() {
                    return Err(error(
                        self.source,
                        expression,
                        "tuple literal has the wrong number of fields",
                    ));
                }
                let value = self.contextual_display(
                    expression,
                    concrete,
                    &tuple.elts,
                    fields.into_iter(),
                    declaration,
                    ExprKind::Tuple,
                )?;
                value
            }
            ast::Expr::BinOp(binary)
                if binary.op == ast::Operator::Add && self.types.element(concrete).is_some() =>
            {
                self.with_expression_site(expression, |checker| {
                    let left = checker.expr_expected(&binary.left, concrete)?;
                    let right = checker.expr_expected(&binary.right, concrete)?;
                    checker.binary_expr(binary.op, left, right, binary)
                })?
            }
            ast::Expr::BinOp(binary)
                if binary.op == ast::Operator::Mult && self.types.element(concrete).is_some() =>
            {
                let left = if matches!(&*binary.left, ast::Expr::List(_)) {
                    self.expr_expected(&binary.left, concrete)?
                } else {
                    self.expr(&binary.left)?
                };
                let right = if left.ty == Type::Int {
                    self.expr_expected(&binary.right, concrete)?
                } else {
                    self.expr_expected(&binary.right, Type::Int)?
                };
                self.binary_expr(binary.op, left, right, expression)?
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
        call: &ast::ExprCall,
        expected: Type,
    ) -> Result<Option<Expr>, String> {
        let Some(Binding::Intrinsic(constructor)) = self.resolve(&call.func) else {
            return Ok(None);
        };
        let value = match constructor {
            Intrinsic::ChainMap if let Type::ChainMap(id) = expected => {
                self.chainmap(call, self.types.mapping(Type::Dict(id)))?
            }
            Intrinsic::Deque if let Some(element) = self.types.deque_element(expected) => {
                self.deque_new(call, Some(element))?
            }
            Intrinsic::Counter if self.types.is_counter(expected) && call.arguments.is_empty() => {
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
            self.require_registered_operation(site)?;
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
        site: &ast::Expr,
        expected: Type,
    ) -> Result<Expr, String> {
        let value = if self.types.is_display_container(expected)
            && self.empty_argument_type(site).is_none()
        {
            self.expr(site)?
        } else {
            self.expr_expected_if(site, expected, |_, _| true)?
        };
        self.container_store(Some(owner), key, value, expected, site)
    }

    /// Only the final conversion into an inferred allocation constrains storage.
    /// Keep checking with the boxed layout through all aliases. The region's
    /// Python lowering owns the allocation and every write, without a copy.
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
            self.require_registered_operation(site)?;
            if !self.unreachable_storage(site) {
                let current = owner.layout.get();
                let item = if first {
                    actual
                } else if self.types.element(current).is_some() {
                    Type::ObjectValue
                } else {
                    Type::PythonObject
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

    /// A Python container stores the original handle when its source satisfies the item type.
    fn coerce_python_item(
        &self,
        mut value: Expr,
        expected: Type,
        site: &ast::Expr,
    ) -> Result<Expr, String> {
        if value.ty == Type::PythonObject {
            let types = self.graph.session.operand_types(self.module);
            if site.is_name_expr() {
                registered::values::refine_operand(types, site, &mut value);
            }
            if value.checked_operand_type() == expected
                || (self.checking_declared_operand
                    && self.registered_result_contract.is_some()
                    && value.checked_operand_type() == Type::PythonObject
                    && types.dynamic_operand(site))
            {
                return Ok(value);
            }
            if let Type::Class(id) = expected
                && types.matches_instance(
                    site,
                    &value,
                    self.classes.declarations.definitions[id].definition,
                )
            {
                return Ok(value);
            }
        }
        self.coerce(value, expected, site)
    }

    /// The display and its elements use the same source positions in either frame.
    fn contextual_display(
        &mut self,
        expression: &ast::Expr,
        ty: Type,
        items: &[ast::Expr],
        fields: impl Iterator<Item = Type>,
        declaration: Option<TypeDeclaration>,
        build: fn(Vec<Expr>) -> ExprKind,
    ) -> Result<Expr, String> {
        let coerce_item = if (self.checked_call_contracts
            || (self.checking_declared_operand && self.registered_result_contract.is_some()))
            && self.registered.is_some()
        {
            Self::coerce_python_item
        } else {
            Self::coerce
        };
        self.with_expression_site(expression, |checker| {
            let values = items
                .iter()
                .zip(fields)
                .map(|(value, ty)| {
                    checker.expr_in_context(value, ty, |_, _| false, coerce_item, declaration)
                })
                .collect::<StdResult<Vec<_>, _>>()?;
            Ok(Expr {
                ty,
                kind: build(values),
            })
        })
    }

    /// Checks both arms under their own narrowing facts, while contextual types
    /// reach literals before the branches join. Only optional promotion can
    /// widen a result; unrelated concrete storage types never share a value.
    fn conditional(
        &mut self,
        value: &ast::ExprIf,
        expected: Option<Type>,
        declaration: Option<TypeDeclaration>,
    ) -> Result<Expr, String> {
        fn empty_display(checker: &Checker<'_>, arm: &ast::Expr) -> bool {
            matches!(arm, ast::Expr::Dict(d) if d.items.is_empty())
                || matches!(arm, ast::Expr::List(l) if l.elts.is_empty())
                || matches!(arm, ast::Expr::Call(c) if c.arguments.args.is_empty()
                    && c.arguments.keywords.is_empty()
                    && matches!(&*c.func, ast::Expr::Name(n) if n.id == "set"
                        && !checker.names.contains_key(n.id.as_str()) && checker.resolve(&c.func).is_none()))
        }
        // An empty display obtains its invariant element type from its sibling
        // when no surrounding annotation supplied one.
        let mut sibling = None;
        self.conditional_with(
            value,
            expected.is_none() && empty_display(self, &value.body),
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
        value: &ast::ExprIf,
        reversed: bool,
        check: impl FnMut(&mut Self, &ast::Expr) -> Result<Expr, String>,
    ) -> Result<Expr, String> {
        let proved = self.prove_conditional_field_reads(value);
        let result = self.conditional_arms(value, reversed, check);
        self.present_reads.truncate(proved);
        result
    }

    fn conditional_arms(
        &mut self,
        value: &ast::ExprIf,
        reversed: bool,
        mut check: impl FnMut(&mut Self, &ast::Expr) -> Result<Expr, String>,
    ) -> Result<Expr, String> {
        let test = self.condition(&value.test)?;
        let mut facts = assignments::Flow::read(self);
        let mut arm = |checker: &mut Self, truth: bool| {
            checker.apply_facts(&value.test, truth);
            let expression = if truth { &*value.body } else { &*value.orelse };
            let guards = checker.present_fields.len();
            checker.enter_namespace_guards(&value.test, truth, &[]);
            if checker.present_fields.len() > guards
                && !narrowing::expression_assignments(expression).is_empty()
            {
                checker.present_fields.truncate(guards);
            }
            checker.guard_field_read(expression, records::present_field(&test, truth));
            let result = check(checker, expression);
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
        // Context can promote both concrete arms for optional storage. Keep the
        // expression's narrower result when those original values agree.
        let yes = assignments::unpromoted(yes);
        let no = assignments::unpromoted(no);
        if let Some((yes, no)) = self.word_arms(&yes, &no) {
            // Arms that are words of known members stay a word, which keeps them.
            let yes = self.coerce(yes, Type::Dyn, &*value.body)?;
            let no = self.coerce(no, Type::Dyn, &*value.orelse)?;
            return Ok(Expr {
                ty: Type::Dyn,
                kind: ExprKind::Conditional(Box::new(test), Box::new(yes), Box::new(no)),
            });
        }
        let ty = self
            .types
            .join_results(yes.ty, no.ty)
            .ok_or_else(|| self.scoped_builtin_error("conditional result storage", value))?;
        let yes = self.coerce(yes, ty, &*value.body)?;
        let no = self.coerce(no, ty, &*value.orelse)?;
        Ok(Expr {
            ty,
            kind: ExprKind::Conditional(Box::new(test), Box::new(yes), Box::new(no)),
        })
    }

    fn apply_facts(&mut self, test: &ast::Expr, truth: bool) {
        for name in narrowing::guaranteed_assignments(test, Some((truth, &self.stable_selections)))
        {
            if let Some(&slot) = self.names.get(&name) {
                self.assigned.insert(slot);
            }
        }
        let always_truthy = |name: &str| {
            self.names.get(name).is_some_and(|&slot| {
                self.types
                    .payload(self.locals[slot])
                    .is_some_and(|payload| self.known_truth(payload) == Some(true))
            })
        };
        for (name, present) in narrowing::facts(test, truth, &always_truthy) {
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
            } else if let Some(&slot) = self.names.get(&name)
                && self.locals[slot] == Type::Dyn
                && let Some(members) = self.narrowed.word(slot)
                && let Some(none) = WordMembers::of(Type::None)
            {
                let members = if present {
                    members.without(none)
                } else {
                    members.intersection(none)
                };
                if !members.is_empty() {
                    self.narrowed.restrict(slot, members);
                }
            } else if let Some((slot, payload)) = self.settled_cell(&name) {
                let key = self.cell_key(slot);
                if present {
                    self.narrowed.insert_mut(key, payload);
                } else {
                    self.narrowed.remove_mut(&key);
                }
            }
        }
        self.apply_instance_facts(test, truth);
        self.apply_literal_fact(test, truth);
    }

    /// Captures the receiver before ordered bounds. Nullable integer operands
    /// preserve omitted bounds without allocating a general slice object.
    fn slice(
        &mut self,
        receiver: Expr,
        slice: &ast::ExprSlice,
        range: TextRange,
    ) -> Result<Expr, String> {
        if let Some(fields) = self.types.fields(receiver.ty) {
            return self.fixed_tuple_slice(receiver, &fields, slice);
        }
        // A slice of a bytearray is a new bytearray of the bytes it holds now.
        if !matches!(receiver.ty, Type::Str | Type::Bytes | Type::ByteArray)
            && self.types.element(receiver.ty).is_none()
        {
            return Err(error(
                self.source,
                slice,
                "slicing requires a concrete list, string, or bytes",
            ));
        }
        let ty = receiver.ty;
        let mut args = vec![receiver];
        // A full slice of a general list has only one source operand. The fixed
        // ABI supplies its omitted bounds when the receiver is emitted.
        let bounds = registered::values::slice_bounds(slice);
        if matches!(ty, Type::List(_)) && bounds.iter().all(Option::is_none) {
            let value = Expr {
                ty,
                kind: ExprKind::Builtin(Builtin::Slice, args),
            };
            return Ok(self.expression_at(range, value));
        }
        let index_type = self.types.optional(Type::Int);
        // Literal slice keys can be shared by repeated evaluations. Leave those
        // with the writer that retained their identity.
        let live = slice.step.is_none()
            && bounds
                .iter()
                .flatten()
                .any(|bound| !bound.is_literal_expr());
        for bound in bounds {
            args.push(if let Some(bound) = bound {
                self.expr_expected(bound, index_type)?
            } else {
                if live && let Some(sites) = &mut self.fixed_sites {
                    sites.leaf(slice.range(), &Expr::none());
                }
                Expr::absent(index_type)
            });
        }
        let value = Expr {
            ty,
            kind: ExprKind::Builtin(Builtin::Slice, args),
        };
        Ok(if live {
            self.expression_at(range, value)
        } else {
            value
        })
    }

    fn registered_in_place_local(&self, name: &str) -> Option<usize> {
        let slot = *self.names.get(name)?;
        (slot >= self.registered_local_start? && !self.declared_slots.contains_key(&slot))
            .then_some(slot)
    }

    /// Loop backedges can observe stores from a previous iteration.
    fn invalidate_loop_facts(
        &mut self,
        body: &[ast::Stmt],
        source: Option<(&pipelines::Prepared, &ast::Expr)>,
    ) -> Result<(), String> {
        let may_delete = narrowing::visit_assignments(body, &mut |name, in_place| {
            // The next iteration can receive the replacement returned by __iadd__ and its peers.
            if in_place.is_some()
                && let Some(slot) = self.registered_in_place_local(name)
            {
                self.locals[slot] = Type::PythonObject;
            }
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
                        node,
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
        let value = if self.python_result_tail.is_some() {
            let operand = value.without_location();
            if let Some(call) = operand.python_call()
                && !self.classes.parsers.has_fixed_call(self.module, call.range)
            {
                return Some(ValueSource::PythonCall);
            }
            operand
        } else {
            value
        };
        match &value.kind {
            ExprKind::Local(slot) => self.assigned.value_source(*slot),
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
            _ => self.globals.container_origin(value),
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
            ValueSource::FrameBinding(_)
            | ValueSource::FrameLocals { .. }
            | ValueSource::PythonCall
            | ValueSource::LiteralStrings(_)
            | ValueSource::InferredListReturn(_)
            | ValueSource::InferredListParameter { .. }
            | ValueSource::Function(_)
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
        let source = source.or_else(|| ValueSource::allocation(value));
        self.assigned.set_value_source(slot, source);
        if self.module_scope {
            self.namespace_assignment(slot, value);
        }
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
                || self.types.method_signature(args[0].ty) == Some(self.locals[slot])
                // A union of classes holds a member under the same pointer.
                || self.union_member(slot, args[0].ty))
        {
            self.narrowed.insert_mut(slot, args[0].ty);
        }
        if let ExprKind::Builtin(Builtin::UnionInject, args) = &value.kind
            && self.union_member(slot, args[0].ty)
        {
            // The store proves the member, as a passed isinstance test would.
            self.narrowed.insert_mut(slot, args[0].ty);
        }
        // A declared word keeps the members the stored value can be.
        self.assigned_word(slot, value);
    }

    /// Dictionary storage has one exact key/value pair of types, even when empty.
    fn dictionary(
        &mut self,
        dict: &ast::ExprDict,
        expected: Option<(Type, Type)>,
        declaration: Option<TypeDeclaration>,
    ) -> Result<Expr, String> {
        if dict.items.iter().any(|item| item.key.is_none()) {
            return self.expanded_dictionary(dict, expected);
        }
        let mut types = expected.or_else(|| {
            if let Some(tables) = self.tuple_table_types(dict) {
                return Some(tables);
            }
            if documents::mixed_scalar_fields(dict) {
                return Some((Type::Str, documents::SCALAR));
            }
            self.graph
                .empty_keywords
                .contains(self.module, dict)
                .then_some((Type::Str, Type::None))
        });
        let mut inferred = None;
        let mut entries = Vec::with_capacity(dict.items.len());
        for item in &dict.items {
            let key = item
                .key
                .as_ref()
                .ok_or_else(|| error(self.source, dict, "dictionary expansion is unsupported"))?;
            let (key, value) = if let Some(owner) = &inferred {
                let (k, v) = types.unwrap();
                (
                    self.inserted_operand(owner, true, key, k)?,
                    self.inserted_operand(owner, false, &item.value, v)?,
                )
            } else if let Some((key_type, value_type)) = types {
                (
                    self.expr_expected_from(key, key_type, declaration)?,
                    self.expr_expected_from(&item.value, value_type, declaration)?,
                )
            } else {
                let key_value = self.expr(key)?;
                if !self.types.hashable_key(key_value.ty) {
                    if key_value.ty == Type::PythonObject {
                        return Err(self.object_builtin_error_with_checked_calls(
                            "dictionary key hashing",
                            key,
                        ));
                    }
                    if matches!(
                        key_value.ty,
                        Type::Class(_) | Type::Bool | Type::Float | Type::None
                    ) {
                        return Err(self.scoped_builtin_error("dictionary key hashing", key));
                    }
                    return Err(error(
                        self.source,
                        key,
                        "dictionary keys must be int, str, bytes, Path, or immutable scalar tuples",
                    ));
                }
                let value = Self::inferred_stream(self.expr(&item.value)?);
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

    /// Literal tables such as `{"a": (1, 2), "b": (3,)}` hold `tuple[int, ...]` values:
    /// displays of different lengths have no common fixed layout.
    fn tuple_table_types(&self, dict: &ast::ExprDict) -> Option<(Type, Type)> {
        let scalar = |expression: &ast::Expr| match expression {
            ast::Expr::StringLiteral(_) => Some(Type::Str),
            ast::Expr::NumberLiteral(n) if matches!(&n.value, ast::Number::Int(value) if value.as_i64().is_some()) => {
                Some(Type::Int)
            }
            _ => None,
        };
        let (mut key, mut element, mut width, mut ragged) = (None, None, None, false);
        for item in &dict.items {
            let found = scalar(item.key.as_ref()?)?;
            if *key.get_or_insert(found) != found {
                return None;
            }
            let ast::Expr::Tuple(tuple) = &item.value else {
                return None;
            };
            ragged |= *width.get_or_insert(tuple.elts.len()) != tuple.elts.len();
            for value in &tuple.elts {
                let found = scalar(value)?;
                if *element.get_or_insert(found) != found {
                    return None;
                }
            }
        }
        ragged.then_some(())?;
        Some((key?, self.types.var_tuple(element?)))
    }

    /// Exact scalar elements keep hashing and equality free of user callbacks.
    fn set_literal(
        &mut self,
        set: &ast::ExprSet,
        expected: Option<Type>,
        declaration: Option<TypeDeclaration>,
    ) -> Result<Expr, String> {
        if set
            .elts
            .iter()
            .any(|value| matches!(value, ast::Expr::Starred(_)))
        {
            return self.expanded_sequence(&set.elts, expected, true, set);
        }
        let mut element = expected;
        let mut inferred = None;
        let mut values = Vec::with_capacity(set.elts.len());
        for value in &set.elts {
            let checked = if let Some(owner) = &inferred {
                self.inserted_operand(owner, false, value, element.unwrap())?
            } else if let Some(element) = element {
                self.expr_expected_from(value, element, declaration)?
            } else {
                self.expr(value)?
            };
            if !self.types.hashable_key(checked.ty) {
                return Err(error(
                    self.source,
                    value,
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
                set,
                "an empty set requires a concrete set[T] context",
            )
        })?;
        Ok(Expr {
            ty: inferred.map_or_else(|| self.types.set(element), |owner| owner.layout.get()),
            kind: ExprKind::Set { element, values },
        })
    }

    /// An object can override the view method and return any iterable.
    fn object_method_iteration(
        &mut self,
        call: &ast::ExprCall,
        method: &ast::ExprAttribute,
        receiver: Expr,
    ) -> Result<Iteration, String> {
        let value = self.call_object_method(call, method, receiver)?;
        self.iteration_value(value, false, call)
    }

    /// Raise a statically known range binding error after evaluating its operands.
    fn range_argument_error(
        &mut self,
        call: &ast::ExprCall,
        returns: Type,
    ) -> Result<Option<Expr>, String> {
        if calls::has_unpacking(call) {
            return Ok(None);
        }
        let Some(message) = imre_ast::range_constructor_error(
            call.arguments.args.len(),
            !call.arguments.keywords.is_empty(),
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
        expression: &ast::Expr,
        split_needle: Option<&str>,
        pull: Option<ir::AsyncPull>,
    ) -> Result<Iteration, String> {
        if pull.is_some() {
            if !self.asynchronous {
                return Err(error(
                    self.source,
                    expression,
                    "asynchronous iteration outside an async function",
                ));
            }
            if self.registered.is_none() {
                return Err(self.classified_error(
                    Kind::FrameSuspension,
                    expression,
                    "asynchronous iteration requires a suspended frame",
                ));
            }
        }
        if self.registered.is_some() {
            // The Python frame supplies the actual object, including subclass overrides.
            // Prepare the same pull/bind/cleanup IR used by the fixed-layout iterators.
            let value = self.expr(expression)?;
            // A Python handle still carries any established element contract. Only an
            // unknown object defers the validity of iteration to its live protocol.
            let element = if pull.is_some() || value.ty == Type::PythonObject {
                Type::PythonObject
            } else {
                self.types
                    .iteration_element(value.ty, false)
                    .or_else(|| self.types.cursor_element(value.ty))
                    .or_else(|| {
                        self.types.fields(value.ty).map(|fields| {
                            self.types
                                .tuple_iteration_element(&fields)
                                .unwrap_or(Type::PythonObject)
                        })
                    })
                    .ok_or_else(|| {
                        error(
                            self.source,
                            expression,
                            "iteration requires an iterable value",
                        )
                    })?
            };
            let input = registered::cursor_input(value, Some(expression.range()), pull, |ty, _| {
                self.hidden(ty)
            });
            // The private item owns the Python handle returned by next(). Its
            // checked element type belongs to the subsequent target binding.
            if element != Type::PythonObject {
                self.narrowed.insert_mut(input.value, element);
            }
            return Ok(Iteration::Prepared(input));
        }
        if let Some(input) = self.pipeline_input(expression, None, split_needle)? {
            return Ok(input);
        }
        if let ast::Expr::Call(call) = expression
            && self.unshadowed_builtin(&call.func, "range")
        {
            if let Some(failure) = self.range_argument_error(call, Type::Int)? {
                return Ok(Iteration::Range(vec![failure]));
            }
            if !call.arguments.keywords.is_empty() || !(1..=3).contains(&call.arguments.args.len())
            {
                return Err(error(
                    self.source,
                    expression,
                    "range requires one to three positional integer arguments",
                ));
            }
            let args = call
                .arguments
                .args
                .iter()
                .map(|argument| self.expr_expected(argument, Type::Int))
                .collect::<StdResult<Vec<_>, _>>()?;
            return Ok(Iteration::Range(args));
        }
        self.iteration_source(expression)
    }

    /// Acquire the live Python iterator and own each item until the next pull.
    fn python_cursor(&mut self, value: Expr, range: TextRange) -> pipelines::Prepared {
        registered::cursor_input(value, Some(range), None, |ty, _| self.hidden(ty))
    }

    /// Prepare cursors and generators for pulling while preserving concrete container iteration.
    fn iteration_value(
        &mut self,
        iterable: Expr,
        items: bool,
        node: &impl Ranged,
    ) -> Result<Iteration, String> {
        if iterable.ty == Type::PythonObject && self.graph.modules[self.module].is_program_source()
        {
            self.require_registered_operation(node)?;
            return Ok(Iteration::Prepared(
                self.python_cursor(iterable, node.range()),
            ));
        }
        if let Some(element) = self.types.cursor_element(iterable.ty) {
            return Ok(Iteration::Prepared(self.prepare_cursor(iterable, element)));
        }
        if let Some(element) = self.types.generator_element(iterable.ty) {
            return Ok(Iteration::Prepared(
                self.prepare_generator(iterable, element),
            ));
        }
        if let Some(prepared) = self.record_iteration(&iterable, node)? {
            return Ok(Iteration::Prepared(prepared));
        }
        Ok(Iteration::Container { iterable, items })
    }

    /// Keeps the original container rooted and owns each item before user code runs.
    fn iteration(&mut self, loop_: &ast::StmtFor, emit: bool) -> Result<statements::Block, String> {
        let mut index = None;
        let mut target = loop_.target.as_ref();
        let input = if loop_.is_async || self.registered.is_some() {
            self.iteration_input(&loop_.iter, None, registered::for_pull(loop_))?
        } else if let ast::Expr::Call(call) = loop_.iter.as_ref()
            && self.resolve(&call.func) == Some(Binding::Intrinsic(Intrinsic::GroupBy))
        {
            return self.groupby_iteration(loop_, call);
        } else if let Some(fields) = self.prepared_split_iteration(&loop_.iter)? {
            fields
        } else if let Some(items) = self.environ_items_loop(&loop_.iter)? {
            items
        } else if let Some((counter, item, iterable)) = self.unpacked_list_enumeration(loop_)? {
            index = Some(counter);
            target = item;
            Iteration::Container {
                iterable,
                items: false,
            }
        } else {
            let input = self.iteration_input(&loop_.iter, self.split_guard(loop_), None)?;
            self.fuse_split(input)
        };
        let mut input = match input {
            Iteration::Container {
                iterable,
                items: false,
            } if let [ast::Stmt::If(guard)] = loop_.body.as_slice()
                && guard.elif_else_clauses.is_empty()
                && matches!(guard.body.as_slice(), [ast::Stmt::Return(_)])
                && let ast::Expr::Name(target) = loop_.target.as_ref()
                && !self.names.contains_key(target.id.as_str())
                && let Some(fields) = self.types.fields(iterable.ty)
                && fields.len() <= 8
                && fields.windows(2).any(|pair| pair[0] != pair[1]) =>
            {
                return self.tuple_search(loop_, target, iterable, &fields, emit);
            }
            input => input,
        };
        // Each match of a known pattern has its groups, while the body leaves the
        // name bound to it.
        let match_groups = loop_
            .target
            .as_name_expr()
            .filter(|name| {
                index.is_none()
                    && !narrowing::assigned_names(&loop_.body).contains(name.id.as_str())
            })
            .and_then(|name| {
                let groups = self.finditer_layouts.get(&loop_.iter.range())?.clone();
                Some((name.id.as_str(), groups))
            });
        let mut item_strings = None;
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
            if let ExprKind::List(values) = &mut iterable.kind {
                // A fresh list of string literals can use the same tuple iteration.
                iterable.ty = self.types.tuple(vec![Type::Str; values.len()]);
                iterable.kind = ExprKind::Tuple(std::mem::take(values));
            }
        }
        // Only the function's own statements retain a cursor until its calling convention is chosen.
        let written = if !self.module_scope
            && self.block_depth == 1
            && !loop_.is_async
            && !self.asynchronous
            && loop_.orelse.is_empty()
            && target.is_name_expr()
            && index.is_none()
            && let Iteration::Container {
                iterable,
                items: false,
            } = &input
            && (self.types.homogeneous_tuple_element(iterable.ty).is_some()
                || self.types.element(iterable.ty).is_some())
            && self
                .fixed_sites
                .as_ref()
                .is_some_and(|s| s.first_operand(loop_.iter.range(), iterable).is_some())
        {
            Some(loop_.iter.range())
        } else {
            None
        };
        if written.is_none()
            && index.is_none()
            && matches!(&input, Iteration::Container { iterable, items: false }
            if matches!(iterable.ty, Type::Tuple(_)) || self.consumes_list(iterable.ty, loop_.iter.range()))
        {
            input =
                Iteration::Prepared(self.prepare_iteration(input, loop_.iter.as_ref(), false)?);
        }
        self.invalidate_loop_facts(
            &loop_.body,
            match &input {
                Iteration::Prepared(input) => Some((input, &loop_.iter)),
                _ => None,
            },
        )?;
        for name in narrowing::expression_assignments(&loop_.target) {
            if let Some(slot) = self.names.get(&name) {
                self.narrowed.remove_mut(slot);
            }
        }
        self.lower_iteration_after(
            (target, index),
            input,
            &loop_.orelse,
            Vec::new(),
            written,
            |checker, body| {
                if let Some(domain) = item_strings
                    && let Some(name) = loop_.target.as_name_expr()
                    && let Some(&slot) = checker.names.get(name.id.as_str())
                    && checker.locals[slot] == Type::Str
                    && checker.assigned.value_source(slot).is_none()
                {
                    checker
                        .assigned
                        .set_value_source(slot, Some(ValueSource::LiteralStrings(domain)));
                }
                let keep = emit && !checker.discarded_function_body();
                let guard_depth = checker.regex_guards.len();
                if let Some((name, groups)) = &match_groups
                    && let Some(&slot) = checker.names.get(*name)
                    && checker.locals[slot] == Type::RegexMatch
                {
                    checker.regex_guards.push((slot, groups.clone()));
                }
                let lowered = checker.lower_block(&loop_.body, keep.then_some(body));
                checker.regex_guards.truncate(guard_depth);
                lowered?;
                // The loop body can select a Python frame while its source contracts are checked.
                Ok(keep && !checker.discarded_function_body())
            },
        )
    }

    /// A guarded return can inspect each fixed tuple field at its own static type.
    /// Capture the entire tuple first, including effects from its later fields.
    fn tuple_search(
        &mut self,
        loop_: &ast::StmtFor,
        target: &ast::ExprName,
        iterable: Expr,
        fields: &[Type],
        emit: bool,
    ) -> Result<(Vec<Statement>, bool), String> {
        let captured = self.hidden(iterable.ty);
        let mut scope = emit.then(|| (vec![Statement::Assign(captured, iterable)], vec![captured]));
        for (index, &ty) in fields.iter().enumerate() {
            let slot = self.declare(target.id.as_str(), ty, target)?;
            self.assigned.insert(slot);
            let output = scope.as_mut().map(|(body, _)| {
                body.push(Statement::Assign(
                    slot,
                    Expr {
                        ty,
                        kind: ExprKind::Field(Box::new(self.local(captured)), index),
                    },
                ));
                body
            });
            self.lower_block(&loop_.body, output)?;
            if index + 1 < fields.len() {
                if let Some((body, clear)) = &mut scope {
                    body.push(Statement::Clear(slot));
                    clear.push(slot);
                }
                self.names.remove(target.id.as_str());
                self.assigned.remove(&slot);
                self.narrowed.remove_mut(&slot);
            }
        }
        let mut result = scope.map(|(body, clear)| vec![Statement::Scope { body, clear }]);
        let falls = self.lower_block(&loop_.orelse, result.as_mut())?;
        Ok((result.unwrap_or_default(), falls))
    }

    /// An unpacked enumerate over a known list needs only its live cursor.
    /// Keep the pipeline for escaping tuples, nested iterators and complex targets.
    fn unpacked_list_enumeration<'s>(
        &mut self,
        loop_: &'s ast::StmtFor,
    ) -> Result<Option<(&'s ast::Expr, &'s ast::Expr, Expr)>, String> {
        let Some([index @ ast::Expr::Name(_), item @ ast::Expr::Name(_)]) =
            pattern_elements(&loop_.target)
        else {
            return Ok(None);
        };
        let ast::Expr::Call(call) = &*loop_.iter else {
            return Ok(None);
        };
        let [source @ ast::Expr::Name(name)] = call.arguments.args.as_ref() else {
            return Ok(None);
        };
        if !matches!(&*call.func, ast::Expr::Name(name) if name.id == "enumerate")
            || !call.arguments.keywords.is_empty()
        {
            return Ok(None);
        }
        let Some(&slot) = self.names.get(name.id.as_str()) else {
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
        Ok(Some((index, item, self.expr(source)?)))
    }

    /// A consumer can evaluate its remaining arguments after acquiring an
    /// iterator, preserving `sum(map(int, values), start())` mutation checks.
    /// Supplying extra statements requires already validated range arguments.
    /// The callback returns whether its checked body needs an executable loop.
    fn lower_iteration_after(
        &mut self,
        (target, index): (&ast::Expr, Option<&ast::Expr>),
        input: Iteration,
        orelse: &[ast::Stmt],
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
            let ast::Expr::Name(name) = target else {
                return Err(error(self.source, target, "range target must be a name"));
            };
            // The counter writes directly to an integer slot, bypassing assign.
            let target = self
                .declare(name.id.as_str(), Type::Int, target)
                .map_err(|failure| {
                    if self.inferred_store_conflict(target, target, &failure) {
                        self.scoped_builtin_error("iteration target", target)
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
                || self.types.sequence_union_element(iterable.ty).is_some())
        {
            let input = self.prepare_container(iterable, false, target, false)?;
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
        if !items && let Some(element) = self.types.generator_element(iterable.ty) {
            let generator = self.prepare_generator(iterable, element);
            return self.lower_prepared_iteration(
                target,
                generator,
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
        if matches!(
            iterable.ty,
            Type::TextIO | Type::StringIO | Type::BinaryIO | Type::BytesIO | Type::CsvReader
        ) {
            let input = if iterable.ty == Type::CsvReader {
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
            // A bytearray is read by position while its length is checked each time.
            .or((iterable.ty == Type::ByteArray && !items).then_some(Type::Int))
            .ok_or_else(|| {
                let reason = error(
                    self.source,
                    target,
                    "iteration requires a concrete list, dictionary, set, string, bytes, or range",
                );
                if iterable.ty == Type::PythonObject {
                    reason.classify(Kind::ScopedObject)
                } else {
                    reason
                }
            })?;
        // A private forward cursor can borrow the UTF-8 bytes of an exact string.
        let (iterable, encoded_bytes) = match iterable {
            Expr {
                kind: ExprKind::Builtin(Builtin::Encode, mut args),
                ..
            } => (args.pop().expect("encode receiver"), true),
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
        let mut source = None;
        let test = if let Some((iterable, slots)) = step {
            if let Some(range) = written
                && iterable.ty != Type::ByteArray
                && matches!(body.as_slice(), [Statement::Assign(..)])
            {
                let Some(Statement::Assign(target, item)) = body.pop() else {
                    unreachable!()
                };
                source = Some(ir::ContainerFor {
                    iterable,
                    slots,
                    range,
                    target,
                    item: Box::new(item),
                    body: Vec::new(),
                });
                None
            } else {
                cleanup.extend(slots);
                let step = pipelines::IndexedPull::over(iterable, slots, &mut output);
                body.push(step.advance);
                Some(step.available)
            }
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
        if let Some(mut input) = source {
            input.body = body;
            let operation = if let Some(sites) = &mut self.fixed_sites {
                sites.container_loop(input)
            } else {
                input.fixed()
            };
            return Ok((vec![operation], falls));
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
                previous.retain_common(current);
            }
            *current = Some(previous);
        }
    }

    fn discarded_function_body(&self) -> bool {
        self.block_depth == 1
            && self.fixed_sites.is_none()
            && (self.placement_only
                || self.discard_unplaced
                || self.registered.is_none()
                    && matches!(self.frame, LexicalFrame::Named(_))
                    && self.unrepresented.borrow().is_some())
    }

    /// Control flow and bindings are still checked when this frame has lost its output.
    fn placed_suite(&mut self, statements: &[ast::Stmt]) -> Result<statements::Block, String> {
        let mut body = Vec::new();
        let output = (!self.discarded_function_body()).then_some(&mut body);
        let falls = self.lower_block(statements, output)?;
        Ok((body, falls))
    }

    /// The else suite is outside this loop, so its transfers target an outer loop.
    /// Only normal completion enters else; break states join after it.
    fn loop_else(
        &mut self,
        orelse: &[ast::Stmt],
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
    fn block(&mut self, statements: &[ast::Stmt]) -> Result<(Vec<Statement>, bool), String> {
        let mut body = Vec::new();
        let falls_through = self.lower_block(statements, Some(&mut body))?;
        Ok((body, falls_through))
    }

    /// Keep binding, flow and diagnostic evidence for every statement. Only the
    /// owner of an executable body collects instructions and frame checkpoints.
    fn lower_block(
        &mut self,
        statements: &[ast::Stmt],
        output: Option<&mut Vec<Statement>>,
    ) -> Result<bool, String> {
        self.lower_block_with_placement(statements, output, None, None)
    }

    /// Let a complete Python body finish a function whose fixed positions no longer match.
    fn lower_block_with_placement(
        &mut self,
        statements: &[ast::Stmt],
        output: Option<&mut Vec<Statement>>,
        place: Option<&mut dyn FnMut(&mut Self) -> bool>,
        function: Option<&ast::StmtFunctionDef>,
    ) -> Result<bool, String> {
        let graph = self.graph;
        // Field reads proved present in this suite end with it.
        let proved = self.present_reads.len();
        if function.is_none() || !graph.modules[self.module].initializer_only {
            let result = self.lower_placed_block(statements, output, place, function);
            self.present_reads.truncate(proved);
            return result;
        }
        let (result, deferred, _) = graph.isolate_object_requests(|| {
            self.lower_placed_block(statements, output, place, function)
        });
        // A helper called during initialization may require its own Python
        // body, but cannot enable fallback for an unrelated caller error.
        if let Some(error) = deferred {
            graph
                .deferred_object_error
                .borrow_mut()
                .get_or_insert(error);
        }
        self.present_reads.truncate(proved);
        result
    }

    fn lower_placed_block(
        &mut self,
        statements: &[ast::Stmt],
        mut output: Option<&mut Vec<Statement>>,
        mut place: Option<&mut dyn FnMut(&mut Self) -> bool>,
        function: Option<&ast::StmtFunctionDef>,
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
                    self.declare(&name, Type::BuiltinClass, &statements[0])?;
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
                let flag = (self.registered_local_start.is_none() || self.interactive_names)
                    .then(|| self.hidden(Type::Bool));
                self.bound_flags.insert(name, flag);
            }
        }
        self.block_depth += 1;
        let mut falls_through = true;
        let reachable = self.reachable;
        // A sibling suite of the same statement may have ended at such an import.
        let absent_sibling = std::mem::take(&mut self.absent_import);
        let enclosing_sum = self.zip_sum_rhs;
        let mut previous_sum = false;
        let mut length_guard = None;
        let mut fallthrough_field = None;
        // Checking an unplaced body still needs the current statement for narrowing.
        let mut discarded = Vec::new();
        for (index, statement) in statements.iter().enumerate() {
            self.assigned.enter_frame_statement(statement);
            if statement.is_if_stmt() {
                self.prove_suite_field_reads(&statements[index..]);
            }
            let mut fresh = None;
            if let ast::Stmt::Assign(assignment) = statement
                && let [ast::Expr::Name(name)] = assignment.targets.as_slice()
                && !self.names.contains_key(name.id.as_str())
            {
                fresh = Some((name, &*assignment.value));
                let later = &statements[index + 1..];
                let empty_list =
                    matches!(&*assignment.value, ast::Expr::List(list) if list.elts.is_empty());
                let empty_dict =
                    matches!(&*assignment.value, ast::Expr::Dict(dict) if dict.items.is_empty());
                // A registered call constructs its set through the live Python binding.
                let empty_set = self.registered.is_none()
                    && matches!(&*assignment.value, ast::Expr::Call(call) if matches!(&*call.func, ast::Expr::Name(value) if value.id == "set" && !self.names.contains_key("set")) && self.resolve(&call.func).is_none() && call.arguments.args.is_empty() && call.arguments.keywords.is_empty());
                let returned = || {
                    later.iter().any(|statement| matches!(statement, ast::Stmt::Return(ret) if matches!(ret.value.as_deref(), Some(ast::Expr::Name(value)) if value.id == name.id)))
                };
                let context = if assignment.value.is_lambda_expr() && !self.module_scope {
                    self.local_lambda_context(name.id.as_str(), later)
                } else if (empty_list && self.types.element(self.returns).is_some()
                    || empty_dict && self.types.mapping(self.returns).is_some())
                    && returned()
                {
                    Some(self.returns)
                } else if empty_list && later.iter().any(|s| matches!(s, ast::Stmt::Assign(a)
                    if matches!(&*a.value, ast::Expr::Name(value) if value.id == name.id)
                    && a.targets.iter().any(|target| matches!(target, ast::Expr::Subscript(sub)
                        if matches!(&*sub.slice, ast::Expr::Slice(_)) && self.target_context(target, None) == Some(self.types.list(documents::ANY)))))) {
                    Some(self.types.list(documents::ANY))
                } else if empty_list || empty_set {
                    self.inserted_element(name.id.as_str(), empty_set, later)
                        .map(|ty| if empty_list { self.types.list(ty) } else { self.types.set(ty) })
                } else {
                    None
                };
                if let Some(ty) = context {
                    let slot = self.declare(name.id.as_str(), ty, name)?;
                    if empty_list || empty_set {
                        self.remember_inferred_container(slot);
                    }
                }
            }
            self.reachable = reachable && falls_through;
            let sum = zip_sums::rhs(statement);
            self.zip_sum_rhs = sum.filter(|_| {
                self.inference.is_none()
                    && (previous_sum || statements.get(index + 1).and_then(zip_sums::rhs).is_some())
            });
            previous_sum = sum.is_some();
            let tuple = length_guard.and_then(|guard| self.guarded_tuple(statement, guard));
            let enclosing_tuple = std::mem::replace(&mut self.fixed_tuple, tuple);
            let parent = self
                .fixed_sites
                .as_mut()
                .and_then(|sites| sites.enter(statement.range()));
            let emitting = output.is_some();
            let body = output.as_deref_mut().unwrap_or(&mut discarded);
            let start = body.len();
            if emitting && self.registered.is_some() && !statement.is_assert_stmt() {
                registered::push_checkpoint(body, statement);
            }
            let ops = body.len();
            let continues = if !self.module_scope
                && self.block_depth == 1
                && fresh.is_some()
                && let Some((target, parser)) = self
                    .saved_datetime_parser(statement, calendar::ParserBinding::Local(statements))
            {
                self.assign(target, parser, Some(body))?;
                true
            } else {
                let depth = self.present_fields.len();
                self.guard_return_field(std::slice::from_ref(statement), fallthrough_field);
                // A loop joins its own exits. A later statement can inspect an if for narrowing.
                let scratch = match statement {
                    ast::Stmt::For(_) => false,
                    ast::Stmt::If(_) | ast::Stmt::Assert(_) => statements
                        .get(index + 1)
                        .is_some_and(|next| next.is_return_stmt() || length_guard.is_some()),
                    _ => true,
                };
                let output =
                    (emitting || self.fixed_sites.is_some() || scratch).then_some(&mut *body);
                // A source-owned function with no earlier instructions already has one writer.
                let tail =
                    function.filter(|_| emitting && start != 0 && index + 1 == statements.len());
                let result = self.statement(statement, output, tail);
                self.present_fields.truncate(depth);
                result?
            };
            let lowered = &mut body[ops..];
            fallthrough_field = records::fallthrough_field(lowered);
            self.fixed_tuple = enclosing_tuple;
            if !self.module_scope
                && let Some((name, rhs)) = fresh
            {
                self.widen_reassigned_text(name, rhs, lowered, &statements[index + 1..])?;
            }
            length_guard = self
                .list_length_guard(statement)
                .or_else(|| length_guard.filter(|guard| fixed_tuples::preserves(*guard, lowered)));
            self.remember_regex_assignment(statement, body, ops, &statements[index + 1..]);
            if let Some(Some(flag)) =
                unbound_locals::assigned(statement).and_then(|n| self.bound_flags.get(n))
            {
                body.push(Statement::Assign(*flag, Expr::boolean(true)));
            }
            if emitting && self.registered.is_none() && body.len() > ops && self.fault_enabled() {
                body.insert(start, self.fault_line(statement));
            }
            self.leave_fixed_site(parent);
            if self.discarded_function_body() {
                // A non-list store can lose its sites before an operation needs Python.
                if let Some(prepare) = place.take_if(|_| {
                    if self.unrepresented.borrow().is_some() {
                        return true;
                    }
                    emitting
                        && match body[ops..].last() {
                            Some(Statement::Assign(_, value)) => {
                                self.types.element(self.returns).is_none()
                                    || self.types.element(value.ty).is_some()
                            }
                            _ => true,
                        }
                }) && prepare(self)
                {
                    break;
                }
                if emitting {
                    *body = Vec::new();
                    output = None;
                }
            }
            if !emitting {
                discarded.clear();
            }
            falls_through &= continues;
            if continues {
                self.absent_import = false;
            } else if self.absent_import {
                // Control leaves at an import that binds nothing: what follows in this
                // block never runs, and may read the names the import would have bound.
                break;
            }
        }
        self.reachable = reachable;
        self.zip_sum_rhs = enclosing_sum;
        self.block_depth -= 1;
        self.absent_import |= absent_sibling;
        Ok(falls_through)
    }

    fn require_registered_operation(&self, site: &impl Ranged) -> Result<(), String> {
        self.require_registered_representation(|| {
            self.classified_error(
                Kind::ScopedObject,
                site,
                "operation requires its compiled object representation",
            )
        })
    }

    fn require_registered_representation(
        &self,
        reason: impl FnOnce() -> Failure,
    ) -> Result<(), String> {
        let mut missing = self.unrepresented.borrow_mut();
        let failure = missing.get_or_insert_with(reason);
        if self.registered_local_start.is_some() {
            return Err(failure.clone());
        }
        Ok(())
    }

    /// Keep Python's in-place update when the result can retain its operand's identity.
    fn defer_in_place_addition(
        &self,
        op: ast::Operator,
        left: Type,
        right: Type,
        source: &impl Ranged,
    ) -> Result<bool, String> {
        if op == ast::Operator::Add
            && (left == Type::PythonObject
                || right == Type::PythonObject
                || (left == right && self.types.element(left).is_some()))
        {
            let failure = self.scoped_builtin_error("in-place addition", source);
            if !self.missing_operation(&failure) {
                return Err(failure);
            }
            return Ok(true);
        }
        Ok(false)
    }

    fn missing_operation(&self, failure: &Failure) -> bool {
        if !failure.is_representation() || !self.graph.modules[self.module].is_program_source() {
            return false;
        }
        self.unrepresented.borrow_mut().get_or_insert_with(|| {
            if let Some(prefix) = self.record_entry_refusal {
                prefix.set(self.reachable.then(|| self.calls.clone()));
            }
            failure.clone()
        });
        self.registered_local_start.is_none()
    }

    /// Check-only operands cannot leave the source region in an executable body.
    fn finish_region<T>(&self, result: Result<T, String>) -> Result<T, String> {
        match (result, self.unrepresented.take()) {
            (Ok(_), Some(failure)) => Err(failure),
            (Err(later), Some(first)) if later.is_representation() => Err(first),
            (
                Err(Failure::PendingSignature { .. }),
                Some(first @ Failure::PendingSignature { .. }),
            ) => Err(first),
            (result, _) => result,
        }
    }

    /// Defer an opaque operation only when its result need not enter typed storage.
    fn defer_object_error(&self, error: &Failure) -> bool {
        let Failure::Diagnostic(diagnostic) = error else {
            return false;
        };
        if !error.is_object() {
            return false;
        }
        if self.module_scope {
            self.graph
                .deferred_initializers
                .borrow_mut()
                .push(diagnostic.clone().in_module(self.graph, self.module));
        }
        if self.registered.is_some() {
            self.unrepresented
                .borrow_mut()
                .get_or_insert_with(|| error.clone());
        } else if self.inference.is_none() {
            self.graph
                .deferred_object_error
                .borrow_mut()
                .get_or_insert_with(|| diagnostic.clone().in_module(self.graph, self.module));
        }
        true
    }

    fn ordinary_entry(&self) -> Option<ModuleId> {
        (self.module_scope
            && self.module == self.graph.entry
            && (self.inference.is_none() || self.module_namespace.is_unexposed())
            && self.block_depth <= 1
            && self.reachable)
            .then_some(self.module)
    }

    fn statement(
        &mut self,
        statement: &ast::Stmt,
        mut output: Option<&mut Vec<Statement>>,
        tail: Option<&ast::StmtFunctionDef>,
    ) -> Result<bool, String> {
        if self.bound_function_imports
            && self.graph.session.sole_local_import(self.module, statement)
        {
            let mut discarded = Vec::new();
            let body = output.unwrap_or(&mut discarded);
            let start = body.len();
            let falls_through = self.lower_statement(statement, Some(body))?;
            // A native intrinsic may have consumed the import without producing its
            // Python namespace operation. Keep its original prepared function in that case.
            if !matches!(
                &body[start..],
                [Statement::Expr(Expr {
                    kind: ExprKind::Builtin(Builtin::RegisteredImport(_), _),
                    ..
                })]
            ) {
                self.require_registered_operation(statement)?;
            }
            return Ok(falls_through);
        }
        if self.registered.is_some() {
            // Fixed layouts can erase Python stores (for example, a local += becomes +).
            // Keep every operation in this frame explicit until it has an object-ABI lowering.
            let supported = match statement {
                ast::Stmt::AnnAssign(_) => true,
                ast::Stmt::Assign(assign) => {
                    assign.targets.iter().all(ast::Expr::is_name_expr)
                        || matches!(
                            assign.targets.as_slice(),
                            [ast::Expr::Attribute(_)
                                | ast::Expr::Subscript(_)
                                | ast::Expr::Tuple(_)
                                | ast::Expr::List(_)]
                        )
                }
                ast::Stmt::AugAssign(assign) => match &*assign.target {
                    ast::Expr::Attribute(_) => true,
                    ast::Expr::Name(name) => {
                        self.registered_in_place_local(name.id.as_str()).is_some()
                    }
                    _ => false,
                },
                ast::Stmt::Assert(_) | ast::Stmt::FunctionDef(_) | ast::Stmt::ClassDef(_) => {
                    self.registered_local_start.is_some()
                }
                ast::Stmt::With(scope) => !scope.is_async,
                ast::Stmt::For(_) | ast::Stmt::While(_) => true,
                ast::Stmt::If(_) => true,
                ast::Stmt::Try(protected) => !protected.is_star,
                ast::Stmt::Break(_) | ast::Stmt::Continue(_) => true,
                ast::Stmt::Return(_) | ast::Stmt::Raise(_) => true,
                ast::Stmt::Expr(_) | ast::Stmt::Pass(_) => true,
                _ => false,
            };
            if !supported {
                if let Some(function) = tail
                    && (self.returns == Type::PythonObject
                        || self.fixed_checks_tail && self.return_declaration.is_some())
                    && let Some(body) = output.as_deref_mut()
                    && let Some(falls) =
                        registered::finish_source_statement(self, function, statement, body)
                {
                    self.returns = Type::PythonObject;
                    self.frame_arguments = FrameArguments::Python;
                    return Ok(falls);
                }
                self.require_registered_operation(statement)?;
            }
        }
        let entry = self.ordinary_entry();
        let enclosing = std::mem::replace(
            &mut self.unhighlighted_call,
            imre_ast::unhighlighted_call(statement),
        );
        let result = self.lower_statement(statement, output);
        if let Some(call) = std::mem::replace(&mut self.unhighlighted_call, enclosing)
            && let Some(sites) = &mut self.fixed_sites
            && sites
                .attributes
                .get(&call)
                .is_some_and(FixedAttribute::has_call_binding)
        {
            sites
                .attributes
                .insert(statement.range(), FixedAttribute::UnhighlightedCall(call));
        }
        if let Err(error) = &result {
            // A boxed operation in a checked source file must not hide a bad call in
            // another function, whether this operation is deferred or stops lowering.
            if self.inference.is_none()
                && self.registered.is_none()
                && !self.graph.modules[self.module].bundled
                && error.is_object()
            {
                self.graph.require_fallback_calls();
            }
            match statement {
                ast::Stmt::Expr(expression)
                    if matches!(error, Failure::PendingSignature { .. })
                        && self.inference.is_some()
                        && self.graph.modules[self.module].is_program_source()
                        && narrowing::expression_assignments(&expression.value).is_empty() =>
                {
                    // The value is discarded. Check independent later statements, but keep
                    // this dependency for the next inference round.
                    let mut blocked = self.unrepresented.borrow_mut();
                    if !matches!(*blocked, Some(Failure::PendingSignature { .. })) {
                        *blocked = Some(error.clone());
                    }
                    return Ok(true);
                }
                ast::Stmt::Expr(_) | ast::Stmt::Assert(_) if self.missing_operation(error) => {
                    return Ok(true);
                }
                ast::Stmt::Assign(assign)
                    if let [ast::Expr::Name(target)] = assign.targets.as_slice()
                        && self.missing_operation(error) =>
                {
                    // Only the representation of the store failed. Normal successors see
                    // its binding, including the type required by a prior declaration.
                    let name = target.id.as_str();
                    let ty = self
                        .names
                        .get(name)
                        .map_or(Type::PythonObject, |&slot| self.locals[slot]);
                    let slot = self.declare(name, ty, target)?;
                    self.assigned_value(slot, &Expr::unrepresented());
                    return Ok(true);
                }
                _ => {}
            }
        }
        result.map_err(|error| error.in_entry_statement(entry, statement.start()))
    }

    fn lower_statement(
        &mut self,
        statement: &ast::Stmt,
        output: Option<&mut Vec<Statement>>,
    ) -> Result<bool, String> {
        if self.module_scope
            && let Some(name) = crate::modules::builtin_reexport(statement)
            && self.graph.modules[self.module]
                .builtin_reexports
                .contains(name)
        {
            // Storing the builtin under its own name leaves every read the builtin.
            return Ok(true);
        }
        let checking = output.is_none();
        let mut discarded = Vec::new();
        let body = output.unwrap_or(&mut discarded);
        // The import runs each module that has not started, parents first.
        let starts = match statement {
            ast::Stmt::Import(_) | ast::Stmt::ImportFrom(_) => {
                self.graph.import_starts(self.module, statement)
            }
            _ => &[],
        };
        // A Python frame imports a source module itself, when it runs.
        let python_import = self.bound_function_imports && !starts.is_empty();
        if !python_import {
            if !self.globals.registered_initializers {
                body.extend(starts.iter().map(|&module| Statement::start_module(module)));
            }
            let graph = self.graph;
            if let Some(absent) = graph.absent_import(self.module, statement) {
                let raise = self.absent_import_raise(statement, absent)?;
                body.push(raise);
                // No statement that follows can read a name this import binds.
                self.absent_import = true;
                return Ok(false);
            }
            if self.graph.local_static_import(self.module, statement) {
                return Ok(true);
            }
        }
        if let ast::Stmt::ImportFrom(import) = statement
            && let Some(bindings) = self.local_sys_import(import)?
        {
            statements::append_block(body, bindings);
            return Ok(true);
        }
        if self.bound_function_imports
            && let Some(import) = registered::registered_import(statement, None)
        {
            body.push(import);
            return Ok(true);
        }
        if self.module_scope && local_functions::type_variable(self.graph, self.module, statement) {
            return Ok(true);
        }
        // Fixed parser schemas absorb their declarations. A recovered Python frame needs
        // the live parser binding and each registration in source order.
        if self.registered_local_start.is_none()
            && self.classes.parsers.declaration(self.module, statement)
        {
            return Ok(true);
        }
        let module = &self.graph.modules[self.module];
        if let ast::Stmt::Global(global) = statement {
            if !self.module_scope
                && !global.names.iter().all(|name| {
                    self.graph.session.unused_global_declaration(self.module, name)
                        || matches!(module.bindings.get(name.as_str()), Some(Binding::Value(first))
                        if first.module == self.module && module.rebound_values.contains(&first.statement))
                })
            {
                // The lexical frame binds these names in its defining module.
                let failure = self.scoped_builtin_error("a named module binding", statement);
                if !self.missing_operation(&failure) {
                    return Err(failure);
                }
            }
            return Ok(true);
        }
        if let Some(first) = module.rebound_target(self.module, statement)
            && (self.module_scope
                || crate::modules::value_target(statement).is_some_and(|target| {
                    self.graph.session.explicitly_global(self.module, target)
                }))
        {
            body.push(self.replace_global(first, statement)?);
            return Ok(true);
        }
        // A refused representation still contributes argument and receiver facts to inference.
        // finish_region discards its body after the remaining operands have been checked.
        if self.registered.is_some()
            && self.unrepresented.borrow().is_some()
            && let Some(targets) = registered::attribute_effects(statement)
            && targets.iter().all(|effect| {
                self.graph
                    .session
                    .is_dynamic_receiver(self.module, &effect.field.value)
            })
        {
            for effect in targets {
                let receiver = usize::from(effect.action == ir::AttributeAction::Store);
                let mut python_receiver = false;
                for (index, operand) in effect.operands().enumerate() {
                    let value = self.expr(operand)?;
                    if index == receiver {
                        python_receiver = value.ty == Type::PythonObject;
                    }
                }
                if !python_receiver {
                    return Err(error(
                        self.source,
                        effect.field,
                        "attribute target requires a Python object",
                    ));
                }
            }
            return Ok(true);
        }
        if let ast::Stmt::Assert(assertion) = statement {
            if self.graph.python_optimization() > 0 {
                assertion_syntax::validate(self.source, assertion)?;
                return Ok(true);
            }
            let test = self.condition(&assertion.test)?;
            let message = if let Some(message) = assertion.msg.as_deref() {
                let successful = self.local_state();
                let value = if self.registered.is_some() {
                    self.expr(message)?
                } else {
                    self.expr_expected(message, Type::Str)?
                };
                self.restore_state(successful);
                Some(value)
            } else {
                None
            };
            self.apply_facts(&assertion.test, true);
            if checking {
                return Ok(true);
            }
            if self.registered.is_some() {
                body.extend(registered::assertion_statements(assertion, test, message));
            } else {
                let failure = Statement::raise(Expr {
                    ty: Type::Exception,
                    kind: ExprKind::Exception {
                        kind: 9,
                        message: message.map(Box::new),
                    },
                });
                body.push(Statement::If(test, Vec::new(), vec![failure]));
            }
            return Ok(true);
        }
        if checking {
            match statement {
                ast::Stmt::If(branch) => return self.if_chain(branch, None),
                ast::Stmt::For(loop_) => return Ok(self.iteration(loop_, false)?.1),
                _ => {}
            }
        }
        let (operation, continues) = self.source_statement(statement, self.module_scope, body)?;
        if let Some(operation @ Statement::Raise(None)) = &operation
            && let Some(sites) = &mut self.fixed_sites
        {
            sites.record(statement.range(), ir::Node::Statement(operation));
        }
        body.extend(operation);
        Ok(continues)
    }

    fn specialized_statement(
        &mut self,
        statement: &ast::Stmt,
    ) -> Result<statements::Block, String> {
        let result = match statement {
            ast::Stmt::ClassDef(class) if !self.module_scope => {
                if self.registered_local_start.is_some() {
                    let header = imre_ast::class_definition_expressions(class)
                        .map(|expr| self.expr(expr))
                        .collect::<Result<Vec<_>, _>>()?;
                    let value = registered::class_definition(class, header);
                    Some(self.bind_local_definition(&class.name, value)?)
                } else {
                    self.define_local_class(class)?;
                    None
                }
            }
            ast::Stmt::AnnAssign(assign) if !imre_ast::annotation_visits_target(assign) => None,
            ast::Stmt::AnnAssign(assign)
                if let Some(operands) =
                    registered::values::bare_target_operands(&assign.target) =>
            {
                let mut body = Vec::new();
                for operand in operands {
                    let (effect, continues) = statements::StatementLowering::effect(self, operand)?;
                    body.extend(effect);
                    if !continues {
                        return Ok((body, false));
                    }
                }
                return Ok((body, true));
            }
            ast::Stmt::AnnAssign(assign) if let ast::Expr::Name(name) = &*assign.target => {
                let document = documents::annotation(self.graph, self.module, &assign.annotation);
                let ty = if document == Some(documents::ANY) {
                    dyn_values::storage(self.graph, Type::ObjectValue)
                } else {
                    match annotation_in_class(
                        &assign.annotation,
                        self.graph,
                        self.module,
                        self.classes.declarations,
                        self.types,
                        self.class,
                    ) {
                        Ok(ty) => dyn_values::storage(self.graph, ty),
                        // The checked Python function stores the RHS. Its local annotation
                        // has no runtime value and the source checker owns its validity.
                        Err(_) if self.checked_call_contracts => Type::PythonObject,
                        Err(error) => return Err(error.into()),
                    }
                };
                if let Some(slot) = self.names.get(name.id.as_str()) {
                    self.inferred_containers.remove(slot);
                }
                let document = if ty == Type::JsonObject {
                    Some(documents::MAP)
                } else {
                    document
                };
                let list_site = (!self.names.contains_key(name.id.as_str())
                    && matches!(assign.value.as_deref(), Some(ast::Expr::List(list)) if list.elts.is_empty())
                    && self.types.element(ty) == Some(self.types.list(Type::ObjectValue))
                    && documents::collects_lists(self.graph, self.module, &assign.annotation))
                    .then(|| assign.start().to_u32());
                let ty = if list_site.is_some_and(|site| {
                    self.types
                        .collects_document_lists(self.module, site, self.class)
                }) {
                    self.types.list(documents::LIST)
                } else {
                    ty
                };
                let checked = match (assign.value.as_deref(), document) {
                    (Some(rhs), Some(document)) => {
                        Some(self.document_annotation_value(rhs, ty, document)?)
                    }
                    _ => None,
                };
                let ty = checked.as_ref().map_or(ty, |value| value.ty);
                let declaration = TypeDeclaration {
                    module: self.module,
                    annotation: assign.annotation.range(),
                };
                // A dominating new annotation evaluates its RHS against the previous binding.
                let outer_local =
                    !self.module_scope && self.block_depth == 1 && self.local_functions.is_empty();
                let replacement =
                    self.names.get(name.id.as_str()).copied().filter(|&old| {
                        outer_local && self.locals[old] != ty && assign.value.is_some()
                    });
                let new_frame_local = self.registered_local_start.is_some()
                    && self.block_depth == 1
                    && !self.names.contains_key(name.id.as_str());
                let slot = if let Some(old) = replacement {
                    old
                } else {
                    let slot = self.declare(name.id.as_str(), ty, statement)?;
                    self.bind_declared_type(slot, declaration);
                    if let Some(site) = list_site {
                        self.document_list_sites.insert(slot, site);
                    } else {
                        self.document_list_sites.remove(&slot);
                    }
                    slot
                };
                if let Some(rhs) = &assign.value {
                    let value = checked.map_or_else(
                        || {
                            self.annotated_local_value(
                                rhs,
                                ty,
                                declaration,
                                &assign.annotation,
                                new_frame_local,
                            )
                        },
                        Ok,
                    )?;
                    if self.ends_before_assignment(&value, &[])? {
                        if let Some(old) = replacement {
                            let slot = self.replacement_slot(name.id.as_str(), old, ty);
                            self.bind_declared_type(slot, declaration);
                        }
                        return Ok((vec![self.statement_at(rhs, Statement::Expr(value))], false));
                    }
                    let value = if self.registered.is_some() && value.ty == Type::PythonObject {
                        let scalar = registered::store_types(self.graph, self.module)
                            .scalar_initializer(&assign.annotation, !self.module_scope);
                        registered::checked_local_scalar(scalar, value)
                    } else {
                        value
                    };
                    self.declare_container(&value, declaration, rhs.as_ref());
                    if replacement.is_some() {
                        let statements = self.replace_local(name.id.as_str(), slot, ty, value);
                        self.bind_declared_type(self.names[name.id.as_str()], declaration);
                        return Ok((statements, true));
                    }
                    if new_frame_local && value.ty == Type::PythonObject {
                        // The declaration checks the source contract. The Python local owns its RHS.
                        self.locals[slot] = value.ty;
                    }
                    self.assigned_value(slot, &value);
                    let statement = Statement::Assign(slot, value);
                    Some(if outer_local {
                        self.statement_at(rhs, statement)
                    } else {
                        statement
                    })
                } else {
                    None
                }
            }
            ast::Stmt::AugAssign(assign) => {
                if let ast::Expr::Subscript(target) = &*assign.target {
                    let list = self.expr(&target.value)?;
                    if self.registered.is_some() && list.ty == Type::PythonObject {
                        let key = registered::values::index_key(&target.slice, &mut |expr| {
                            self.expr(expr)
                        })?;
                        let rhs = self.expr(&assign.value)?;
                        return Ok((
                            vec![Statement::AugmentItem(
                                list,
                                key,
                                ir::ItemUpdate::Protocol(assign.op.as_str()),
                                rhs,
                            )],
                            true,
                        ));
                    }
                    let list = self.json_mutation_receiver(list, target)?;
                    let (key, element) = if let Some(mapping) = self.types.mapping(list.ty) {
                        mapping
                    } else {
                        let element = self.types.indexed_element(list.ty).ok_or_else(|| {
                            error(
                                self.source,
                                target,
                                "augmented item assignment requires a typed list or dictionary",
                            )
                        })?;
                        (Type::Int, element)
                    };
                    let index = if matches!(list.ty, Type::Deque(_)) {
                        self.integer_index(&target.slice)?
                    } else {
                        self.expr_expected(&target.slice, key)?
                    };
                    let value = self.expr(&assign.value)?;
                    if self.defer_in_place_addition(assign.op, element, value.ty, target)? {
                        return Ok((Vec::new(), true));
                    }
                    if !matches!(element, Type::Int | Type::Float) {
                        return Err(error(
                            self.source,
                            target,
                            "augmented items require int or float storage",
                        ));
                    }
                    let value = self.integer_operand(assign.op, value, element);
                    let (op, result) = self.binary_op(assign.op, element, value.ty, statement)?;
                    self.expect(element, result, statement)?;
                    Some(Statement::AugmentItem(
                        list,
                        index,
                        ir::ItemUpdate::Fixed(op),
                        value,
                    ))
                } else if let Some(effect) = registered::attribute_write(statement) {
                    let target = effect.field;
                    let receiver = Self::weak_target(self.expr(&target.value)?);
                    if self.registered.is_some() {
                        if self.types.payload(receiver.ty).unwrap_or(receiver.ty)
                            == Type::PythonObject
                        {
                            let rhs = self.expr(&assign.value)?;
                            let update = effect.statement(vec![receiver, rhs]);
                            return Ok((vec![update], true));
                        }
                        self.require_registered_operation(statement)?;
                    }
                    if let Type::Native(class) = receiver.ty {
                        let slot = self.hidden(receiver.ty);
                        let old = self.native_attribute(class, self.local(slot), target)?;
                        let rhs = self.expr(&assign.value)?;
                        let combined = self.binary_expr(assign.op, old, rhs, statement)?;
                        let put = self.native_store(class, self.local(slot), target, combined)?;
                        return Ok((
                            vec![Statement::Scope {
                                body: vec![Statement::Assign(slot, receiver), put],
                                clear: vec![slot],
                            }],
                            true,
                        ));
                    }
                    if let Some(property @ (class, _)) = self.writable_property(receiver.ty, target)
                    {
                        let slot = self.hidden(receiver.ty);
                        let record = Self::exception_record(self.local(slot));
                        let old = self.class_attribute(target, class, Some(record), None)?;
                        let rhs = self.expr(&assign.value)?;
                        let combined = self.binary_expr(assign.op, old, rhs, statement)?;
                        if self.types.element(combined.ty).is_some() {
                            return Err(error(
                                self.source,
                                target,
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
                    if let Some(class) =
                        self.mutable_instance_data(receiver.ty, target.attr.as_str())
                    {
                        // Read through the instance (its own value or the class's), then
                        // bind the result on the instance, as `a.x = a.x + rhs` does.
                        let slot = self.hidden(receiver.ty);
                        let old = self.class_attribute(target, class, Some(self.local(slot)), None)?;
                        let rhs = self.expr(&assign.value)?;
                        let combined = self.binary_expr(assign.op, old, rhs, statement)?;
                        if self.types.element(combined.ty).is_some() {
                            return Err(error(
                                self.source,
                                target,
                                "in-place list operations are unsupported",
                            ));
                        }
                        let put =
                            self.store_instance_data(class, target, self.local(slot), combined)?;
                        return Ok((
                            vec![Statement::Scope {
                                body: vec![Statement::Assign(slot, receiver), put],
                                clear: vec![slot],
                            }],
                            true,
                        ));
                    }
                    if self.types.is_record_union(receiver.ty) {
                        // The member selected by the class id updates its own field.
                        let update = self.dispatch_union(receiver, target, |checker, member| {
                            if checker.writable_property(member.ty, target).is_some() {
                                return Err(error(
                                    checker.source,
                                    target,
                                    "an augmented property assignment needs a narrowed receiver",
                                )
                                .into());
                            }
                            let update =
                                checker.augment_field(assign, target, member, statement, false)?;
                            Ok(Expr::scope(vec![update], Expr::none(), Vec::new()))
                        })?;
                        return Ok((vec![Statement::Expr(update)], true));
                    }
                    Some(self.augment_field(assign, target, receiver, statement, true)?)
                } else if let ast::Expr::Name(name) = &*assign.target {
                    let left = self.expr(&assign.target)?;
                    if self.registered_local_start.is_some() {
                        let right = self.expr(&assign.value)?;
                        let value = registered::in_place(assign.op, left, right);
                        let slot = self.names[name.id.as_str()];
                        // An in-place or reflected method can replace the unannotated local.
                        self.locals[slot] = Type::PythonObject;
                        self.assigned_value(slot, &value);
                        return Ok((vec![Statement::Assign(slot, value)], true));
                    }
                    if assign.op == ast::Operator::Add && self.types.element(left.ty).is_some() {
                        // Check the same inserted items as extend. Python owns the in-place
                        // update and writes the original list back even if the RHS rebinds it.
                        let declaration = self.value_declaration(&left);
                        let origin = self.value_source(&left);
                        self.extend_list(left, &assign.value, None, Builtin::Append)
                            .map_err(|e| e.expected_from(declaration, assign.value.range()))?;
                        if let Some(&slot) = self.names.get(name.id.as_str()) {
                            self.assigned.set_value_source(slot, origin);
                        }
                        self.require_registered_operation(statement)?;
                        return Ok((Vec::new(), true));
                    }
                    if assign.op == ast::Operator::Add
                        && let Some(element) = self.types.deque_element(left.ty)
                    {
                        let value = self.deque_extend(left, element, &assign.value, "__iadd__")?;
                        let mut suite = Vec::with_capacity(1);
                        self.assign(&assign.target, value, Some(&mut suite))?;
                        return Ok((suite, true));
                    }
                    if matches!(
                        assign.op,
                        ast::Operator::BitOr
                            | ast::Operator::BitAnd
                            | ast::Operator::Sub
                            | ast::Operator::BitXor
                    ) && let Some(member) = self.types.frozen_set_element(left.ty)
                    {
                        // A frozen set has no in-place form: the name is rebound to
                        // the new set and other references keep the old one.
                        let (right, right_member) = self.union_operand(&assign.value)?;
                        let Some(right_member) = right_member else {
                            return Err(error(
                                self.source,
                                &*assign.value,
                                "an in-place frozenset operator requires a set operand",
                            ));
                        };
                        self.expect(member, right_member, &*assign.value)?;
                        let value = self.set_algebra(assign.op, left, right, member);
                        if let Some(first) = self.rebound_global(name, &assign.target) {
                            return Ok((vec![self.store_global(first, value, statement)?], true));
                        }
                        let mut suite = Vec::with_capacity(1);
                        self.assign(&assign.target, value, Some(&mut suite))?;
                        return Ok((suite, true));
                    }
                    let right = self.expr(&assign.value)?;
                    if let Some(value) =
                        self.special_binary(assign.op, true, &left, &right, statement)?
                    {
                        let mut suite = Vec::with_capacity(1);
                        self.assign(&assign.target, value, Some(&mut suite))?;
                        return Ok((suite, true));
                    }
                    if self.defer_in_place_addition(assign.op, left.ty, right.ty, statement)? {
                        if let Some(&slot) = self.names.get(name.id.as_str()) {
                            self.assigned_value(slot, &Expr::unrepresented());
                        }
                        return Ok((Vec::new(), true));
                    }
                    let value = if self.types.is_counter(left.ty) {
                        self.counter_math(assign.op, left, right, true, statement)?
                    } else if assign.op == ast::Operator::Div
                        && (left.ty.is_path() || right.ty.is_path())
                    {
                        self.path_join(left, right, statement)?
                    } else {
                        self.binary_expr(assign.op, left, right, statement)?
                    };
                    if self.types.element(value.ty).is_some() {
                        return Err(error(
                            self.source,
                            statement,
                            "in-place list operations are unsupported",
                        ));
                    }
                    if let Some(first) = self.rebound_global(name, &assign.target) {
                        // The operator produced a new value, so the update is a plain store
                        // to the module cell, as for `name = name <op> value`.
                        return Ok((vec![self.store_global(first, value, statement)?], true));
                    }
                    let mut suite = Vec::with_capacity(1);
                    self.assign(&assign.target, value, Some(&mut suite))?;
                    return Ok((suite, true));
                } else {
                    return Err(error(
                        self.source,
                        statement,
                        "unsupported assignment target",
                    ));
                }
            }
            ast::Stmt::Delete(delete) => {
                let mut statements = Vec::new();
                for target in &delete.targets {
                    if matches!(target, ast::Expr::Attribute(_))
                        && self.resolve(target) == Some(Binding::Intrinsic(Intrinsic::Stdout))
                    {
                        statements.push(Statement::Expr(Expr {
                            ty: Type::None,
                            kind: ExprKind::Builtin(Builtin::SysStdoutDelete, vec![]),
                        }));
                        continue;
                    }
                    if matches!(target, ast::Expr::Attribute(_))
                        && self.resolve(target) == Some(Binding::Intrinsic(Intrinsic::BuiltinsLast))
                    {
                        statements.push(Statement::Expr(Expr {
                            ty: Type::None,
                            kind: ExprKind::Builtin(Builtin::BuiltinsDeleteLast, vec![]),
                        }));
                        continue;
                    }
                    if let ast::Expr::Name(name) = target
                        && let Some(&slot) = self.names.get(name.id.as_str())
                        && matches!(
                            self.locals[slot],
                            Type::Cursor(_) | Type::SimpleNamespace(_)
                        )
                    {
                        if !self.assigned.contains(&slot) {
                            return Err(error(
                                self.source,
                                target,
                                "deletion requires a bound local",
                            ));
                        }
                        self.assigned.remove(&slot);
                        self.narrowed.remove_mut(&slot);
                        statements.push(Statement::Clear(slot));
                        continue;
                    }
                    if let ast::Expr::Attribute(attr) = target {
                        let receiver = self.expr(&attr.value)?;
                        if receiver.ty == Type::PythonObject
                            || matches!(self.resolve(&attr.value), Some(Binding::Module(_)))
                        {
                            return Err(
                                self.scoped_builtin_error("deleting an object attribute", attr)
                            );
                        }
                        if let Some(name) = self.boxed_float_attribute(attr, receiver.ty) {
                            return Err(self.scoped_builtin_error(name, attr));
                        }
                        if matches!(receiver.ty, Type::Coroutine(_))
                            && attr.attr.as_str() == "cr_origin"
                        {
                            return Err(self.object_builtin_error("coroutine.cr_origin", attr));
                        }
                        if receiver.ty == Type::CodecInfo
                            && matches!(
                                attr.attr.as_str(),
                                "_is_text_encoding" | "incrementaldecoder" | "incrementalencoder"
                            )
                        {
                            return Err(self.object_builtin_error(attr.attr.as_str(), attr));
                        }
                        if matches!(receiver.ty, Type::Popen(..)) && attr.attr.as_str() == "poll" {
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
                            self.mutable_instance_data(receiver.ty, attr.attr.as_str())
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
                        return Err(self.scoped_builtin_error("deleting a module binding", target));
                    }
                    let ast::Expr::Subscript(target) = target else {
                        return Err(error(
                            self.source,
                            target,
                            "deletion requires a dictionary subscript",
                        ));
                    };
                    if let Some(ty) = self.environ_item_type(&target.value) {
                        let key = self.expr_expected(&target.slice, ty)?;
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
                    let receiver = self.expr(&target.value)?;
                    if self.special_slot(receiver.ty, "__delitem__").is_some()
                        && !target.slice.is_slice_expr()
                    {
                        let key = self.expr(&target.slice)?;
                        let deleted = self.record_primitive(receiver, "__delitem__", &[key], target)?;
                        statements.push(Statement::Expr(deleted));
                        continue;
                    }
                    if receiver.ty == Type::PythonObject
                        && (self.registered.is_some() || self.is_module_namespace(&receiver))
                    {
                        let key = registered::values::index_key(&target.slice, &mut |expr| {
                            self.expr(expr)
                        })?;
                        statements.push(Statement::Expr(registered::delete_item(receiver, key)));
                        continue;
                    }
                    if matches!(receiver.ty, Type::Deque(_)) {
                        let index = self.integer_index(&target.slice)?;
                        statements.push(Statement::Expr(Expr {
                            ty: Type::None,
                            kind: ExprKind::Builtin(
                                Builtin::DequeDelete { method: false },
                                vec![receiver, index],
                            ),
                        }));
                        continue;
                    }
                    if matches!(receiver.ty, Type::ListInt | Type::List(_)) {
                        let receiver = self.json_mutation_receiver(receiver, target)?;
                        self.keep_module_list_layout(&receiver);
                        let mut args = vec![receiver];
                        if let ast::Expr::Slice(slice) = &*target.slice {
                            let bound = self.types.optional(Type::Int);
                            for part in registered::values::slice_bounds(slice) {
                                args.push(match part {
                                    Some(part) => self.expr_expected(part, bound)?,
                                    None => Expr::absent(bound),
                                });
                            }
                        } else {
                            args.push(self.integer_index(&target.slice)?);
                        }
                        statements.push(Statement::Expr(Expr {
                            ty: Type::None,
                            kind: ExprKind::Builtin(Builtin::ListDelete, args),
                        }));
                        continue;
                    }
                    let (key, _) = self.types.mapping(receiver.ty).ok_or_else(|| {
                        error(
                            self.source,
                            target,
                            "deletion requires a list or dictionary subscript",
                        )
                    })?;
                    let key = self.expr_expected(&target.slice, key)?;
                    self.graph
                        .checked_dict_deletion(self.module, target.range());
                    statements.push(Statement::Expr(registered::delete_item(receiver, key)));
                }
                return Ok((statements, true));
            }
            ast::Stmt::Match(branch) => return self.match_statement(branch),
            ast::Stmt::While(loop_) => {
                self.invalidate_loop_facts(&loop_.body, None)?;
                for name in narrowing::expression_assignments(&loop_.test) {
                    if let Some(slot) = self.names.get(&name) {
                        self.narrowed.remove_mut(slot);
                        self.assigned
                            .set_type_source(*slot, self.declared_slots.get(slot).copied());
                    }
                }
                let test = self.condition(&loop_.test)?;
                let entered = match &*loop_.test {
                    ast::Expr::BooleanLiteral(literal) => Some(literal.value),
                    ast::Expr::NumberLiteral(ast::ExprNumberLiteral {
                        value: ast::Number::Int(n),
                        ..
                    }) => Some(n.as_i64() != Some(0)),
                    _ => None,
                };
                let namespace = self.module_namespace.clone();
                let facts = self.narrowed.clone();
                let before = self.assigned.clone();
                self.apply_facts(&loop_.test, true);
                self.loop_breaks.push(None);
                let (body, _) = self.placed_suite(&loop_.body)?;
                let breaks = self.loop_breaks.pop().unwrap();
                self.assigned.after_iteration(before);
                self.narrowed = facts;
                self.apply_facts(&loop_.test, false);
                if entered == Some(false) {
                    self.module_namespace = namespace;
                } else {
                    self.module_namespace.join(&namespace);
                }
                let can_exhaust = entered != Some(true);
                let (orelse, falls) = self.loop_else(&loop_.orelse, breaks, can_exhaust)?;
                let statement =
                    (!self.discarded_function_body()).then(|| Statement::While(test, body, orelse));
                return Ok((statement.into_iter().collect(), falls));
            }
            ast::Stmt::With(with_) if !with_.is_async => {
                if self.registered.is_some() {
                    return contexts::python_with(
                        self,
                        self.source,
                        with_,
                        |cx, source| {
                            let manager = cx.expr(source)?;
                            if manager.ty != Type::PythonObject {
                                cx.require_registered_operation(source)?;
                            }
                            Ok(manager)
                        },
                        |cx, suite, output| {
                            let falls = cx.lower_block(suite, Some(output))?;
                            if cx.registered_result_contract.is_some() && !falls {
                                cx.assigned.suppressed_exit = true;
                            }
                            Ok(falls)
                        },
                    );
                }
                let keep_body = !self.discarded_function_body();
                if !with_.body.iter().any(ast::Stmt::is_function_def_stmt) {
                    return self.with_items(&with_.items, &with_.body, keep_body);
                }
                let enclosing = self.local_functions.clone();
                self.collect_suite_definitions(&with_.body, false)?;
                let result = self.with_items(&with_.items, &with_.body, keep_body);
                self.local_functions = enclosing;
                return result;
            }
            ast::Stmt::With(with_) if self.asynchronous => {
                return self.async_with(&with_.items, &with_.body);
            }
            ast::Stmt::Import(_) | ast::Stmt::ImportFrom(_)
                if self.graph.command_startup.is_some() =>
            {
                return Err(self.object_runtime_export("a conditional or local import", statement));
            }
            ast::Stmt::Import(_) | ast::Stmt::ImportFrom(_) if !self.suite_imports => None,
            ast::Stmt::Import(_) | ast::Stmt::ImportFrom(_)
                if self.module_scope && self.in_try_body =>
            {
                return Err(self.scoped_builtin_error("a protected import", statement));
            }
            // The value of a module-level `type` statement is evaluated only when the
            // alias object is asked for it, so the statement itself cannot fail. The
            // name annotates values; reading it as a value is refused where it is read.
            // An alias with no native layout, or a cyclic one, keeps the object runtime.
            ast::Stmt::TypeAlias(alias)
                if self.module_scope
                    && alias.type_params.is_none()
                    && matches!(
                        self.resolve(&alias.name),
                        Some(Binding::TypeAlias(..))
                    )
                    && annotation_in_class(
                        &alias.name,
                        self.graph,
                        self.module,
                        self.classes.declarations,
                        self.types,
                        self.class,
                    )
                    .is_ok() =>
            {
                None
            }
            ast::Stmt::TypeAlias(_) => {
                return Err(self.scoped_builtin_error("type alias declaration", statement));
            }
            _ => {
                return Err(error(
                    self.source,
                    statement,
                    self.graph
                        .local_import_error(self.module, statement)
                        .unwrap_or("unsupported statement in the Imre subset"),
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
        items: &[ast::WithItem],
        body: &[ast::Stmt],
        keep_body: bool,
    ) -> Result<(Vec<Statement>, bool), String> {
        let enclosing = self.suppressed_exits.len();
        let lowered = contexts::with_items(
            self,
            items.iter().enumerate(),
            |scope, (index, item), out| {
                scope.acquire_with(
                    out,
                    item,
                    &items[index + 1..],
                    body,
                    keep_body || items.len() > 1,
                )
            },
            |scope, protected| scope.lower_block(body, keep_body.then_some(protected)),
        );
        let mut suppressed = self.suppressed_exits.split_off(enclosing).into_iter();
        let (statements, falls) = lowered?;
        let Some(mut entry) = suppressed.next() else {
            return Ok((statements, falls));
        };
        // A suppressed exception leaves the suite wherever it was raised, like
        // a handler that completes: later statements see only the entry state
        // less everything the suite may have rebound or deleted.
        let mut exit = falls.then(|| self.local_state());
        let (deleted, _) = narrowing::protected_deletions(body);
        for name in &deleted {
            if let Some(slot) = self.names.get(name) {
                entry.assigned.remove(slot);
            }
        }
        for name in &narrowing::assigned_names(body) {
            if let Some(slot) = self.names.get(name) {
                entry.narrowed.remove_mut(slot);
                entry
                    .assigned
                    .set_type_source(*slot, self.declared_slots.get(slot).copied());
            }
        }
        self.restore_state(entry);
        self.merge_exit(&mut exit);
        self.restore_state(exit.expect("merged the suppressed exit"));
        Ok((statements, true))
    }

    fn acquire_with<'s>(
        &mut self,
        out: &'s mut Vec<Statement>,
        item: &ast::WithItem,
        remaining: &[ast::WithItem],
        body: &[ast::Stmt],
        keep_region: bool,
    ) -> Result<contexts::Protected<'s>, String> {
        use std::ops::ControlFlow::{Break, Continue};
        if let ast::Expr::Call(call) = &item.context_expr
            && self.resolve(&call.func) == Some(Binding::Intrinsic(Intrinsic::CatchWarnings))
        {
            if !call.arguments.keywords.is_empty() {
                return Err(self.scoped_builtin_error("warnings.catch_warnings", call));
            }
            self.arguments(call, &[], None)?;
            let mut protected = Vec::new();
            if let Some(target) = &item.optional_vars {
                self.store_value(target, Expr::none(), None, Some(&mut protected))?;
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
        let temporary = if let ast::Expr::Call(call) = &item.context_expr
            && matches!(
                self.resolve(&call.func),
                Some(Binding::Intrinsic(Intrinsic::TemporaryDirectory))
            ) {
            Some(call)
        } else {
            None
        };
        let manager = if let Some(call) = temporary {
            self.temporary_directory(call)?
        } else {
            self.expr(&item.context_expr)?
        };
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
        if manager.ty == Type::GeneratorContext {
            return Ok(Continue(self.enter_generator_context(out, item, manager)?));
        }
        let stored = self.types.directory_value(manager.ty);
        let archive = manager.ty == Type::ZipFile;
        let token = matches!(manager.ty, Type::ContextToken(_));
        let socket = manager.ty == Type::Socket;
        let lock = manager.ty == Type::ThreadLock;
        let pool = manager.ty == Type::ThreadPool;
        let native_close = match manager.ty {
            Type::Native(class) => class.close(),
            _ => None,
        };
        let server = match manager.ty {
            Type::Class(class) if self.is_tcpserver(class) => Some(class),
            _ => None,
        };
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
        let file = matches!(
            manager.ty,
            Type::TextIO | Type::StringIO | Type::BinaryIO | Type::BytesIO
        );
        if temporary.is_none()
            && stored.is_none()
            && !archive
            && !token
            && !socket
            && !lock
            && !pool
            && native_close.is_none()
            && server.is_none()
            && !popen
            && context_methods.is_none()
            && !file
        {
            if let Type::Class(class) = manager.ty
                && let Some(pack) = self.closing_record(class)
            {
                return Ok(Continue(
                    self.enter_record_context(out, item, pack, manager)?,
                ));
            }
            let failure = error(
                self.source,
                &item.context_expr,
                "with requires a supported file, socket, ZIP archive, or directory context",
            );
            if manager.ty == Type::PythonObject {
                let failure = failure.classify(Kind::ScopedObject);
                if self.missing_operation(&failure) {
                    // __enter__ supplies the optional target. Its storage is unknown,
                    // but the same checker can bind it and check the protected suite.
                    if let Some(target) = &item.optional_vars {
                        self.store_value(target, Expr::unrepresented(), None, None)?;
                    }
                    return Ok(Continue(out));
                }
                return Err(failure);
            }
            return Err(failure);
        }
        let captured = self.hidden(manager.ty);
        let mut protected = (keep_region || !file).then(Vec::new);
        if let Some(target) = &item.optional_vars {
            if !matches!(&**target, ast::Expr::Name(_)) {
                return Err(error(
                    self.source,
                    target.as_ref(),
                    "with targets must be local names",
                ));
            }
            let value = if let Some(ty) = stored {
                paths::operation(
                    ir::PathOperation::ContextEnter,
                    ty,
                    vec![self.local(captured)],
                )
            } else {
                self.local(captured)
            };
            self.assign(target, value, protected.as_mut())?;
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
        } else if socket {
            Builtin::Socket(ir::SocketOp::Close)
        } else if lock {
            Builtin::process(ir::ProcessOperation::LockRelease)
        } else if pool {
            Builtin::process(ir::ProcessOperation::PoolShutdown { wait: true })
        } else if let Some(close) = native_close {
            Builtin::Native(close)
        } else if archive {
            Builtin::ZipClose
        } else {
            Builtin::TextClose
        };
        let cleanup = if let Some(class) = server {
            self.tcpserver_context_exit(class, self.local(captured), &item.context_expr)?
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
    fn simple_exception(&mut self, call: &ast::ExprCall, kind: u32) -> Result<Expr, String> {
        let value = self.exception_constructor(call, kind)?;
        self.record_named_call(call, &value);
        Ok(value)
    }

    fn exception_constructor(&mut self, call: &ast::ExprCall, kind: u32) -> Result<Expr, String> {
        if self.is_import_error(kind) {
            return self.import_error(call, kind, None);
        }
        if kind == 32 {
            return self.system_exit(call, false);
        }
        if matches!(kind, 0 | 18 | 25..=31 | 34) {
            return Err(error(
                self.source,
                call,
                "this exception category is catch-only",
            ));
        }
        if !call.arguments.keywords.is_empty() || call.arguments.args.len() > 1 {
            return Err(error(
                self.source,
                call,
                "builtin exceptions accept zero arguments or one typed argument",
            ));
        }
        let arg = call
            .arguments
            .args
            .first()
            .map(|v| self.expr(v))
            .transpose()?;
        let arg = match arg {
            Some(v) if matches!(v.ty, Type::StrLiteral(_)) => {
                Some(self.coerce(v, Type::Str, call)?)
            }
            other => other,
        };
        if arg.as_ref().is_some_and(|v| v.ty != Type::Str) {
            let v = arg.unwrap();
            // A value declared `object` already is a runtime object; the error keeps it
            // as its argument and formats it with its own str and repr when observed.
            if v.ty != Type::ObjectValue
                && (!matches!(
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
            ) || !dataclass_values::can_format(v.ty, self.types, self.classes))
            {
                return Err(error(
                    self.source,
                    call,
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

    fn fault_enabled(&self) -> bool {
        self.graph
            .command_startup
            .as_ref()
            .is_some_and(|(flags, _)| flags.faulthandler)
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

    fn fault_line(&self, site: &impl Ranged) -> Statement {
        Statement::Expr(Expr {
            ty: Type::None,
            kind: ExprKind::Builtin(Builtin::FaultLine(self.source_line(site.start())), vec![]),
        })
    }

    fn fault_frame(&self, body: &mut Vec<Statement>, name: &str, start: TextSize) {
        if self.fault_enabled() {
            body.insert(
                0,
                fault_frame_statement(self.source_filename(), name, self.source_line(start)),
            );
        }
    }

    fn fixed_frame(&mut self) -> Arc<ir::FixedFrame> {
        match &self.frame {
            LexicalFrame::Positioned(frame) => Arc::clone(frame),
            LexicalFrame::Named(name) => {
                let frame = Arc::new(ir::FixedFrame {
                    filename: self.source_filename(),
                    function: name.clone(),
                });
                self.frame = LexicalFrame::Positioned(Arc::clone(&frame));
                frame
            }
        }
    }

    fn checked_builtin_call(
        &mut self,
        operation: fn(Option<Box<ir::FixedOrigin>>) -> Builtin,
        call: &ast::ExprCall,
        args: &[Expr],
    ) -> Builtin {
        let builtin = operation(None);
        if builtin.contract(args).may_raise {
            operation(Some(Box::new(self.call_origin(call))))
        } else {
            builtin
        }
    }

    fn call_origin(&mut self, call: &ast::ExprCall) -> ir::FixedOrigin {
        self.fixed_origin(call.range(), Some((call.func.end(), b'(')))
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
        raise: &ast::StmtRaise,
        raised: Expr,
        cause: &ast::Expr,
    ) -> Result<(Expr, Option<Expr>), String> {
        if let ExprKind::Builtin(Builtin::Process(ir::ProcessOperation::ExceptionAt, _), args) =
            &raised.kind
            && matches!(
                &args[1].kind,
                ExprKind::Int(_) | ExprKind::Unary(UnaryOp::USub, _)
            )
            && let ExprKind::Local(slot) = args[0].kind
            && let Some(name) = cause.as_name_expr()
            && self.names.get(name.id.as_str()) == Some(&slot)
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
        if !matches!(
            raised.kind,
            ExprKind::Exception { .. }
                | ExprKind::Builtin(
                    Builtin::NamedException { .. }
                        | Builtin::ImportErrorNew { .. }
                        | Builtin::ExceptionArgument(_),
                    _
                )
        ) && !matches!(&raised.kind,
            ExprKind::Builtin(Builtin::Process(ir::ProcessOperation::ExceptionView, _),args)
                if matches!(args[0].kind, ExprKind::Builtin(Builtin::NamedException { .. } | Builtin::ImportErrorNew { .. }, _)))
        {
            return Err(error(
                self.source,
                raise,
                "explicit causes require a freshly constructed builtin exception",
            ));
        }
        let expected = self.types.optional(Type::Exception);
        let cause = if let Some(cause) = self.raised_class(cause)? {
            self.coerce(cause, expected, raise)?
        } else {
            self.expr_expected(cause, expected)?
        };
        Ok((raised, Some(cause)))
    }

    fn raised_class(&mut self, value: &ast::Expr) -> Result<Option<Expr>, String> {
        let Some(kind) = self.exception_category(value) else {
            return Ok(None);
        };
        if self.class_reference(value).is_some() {
            return Err(error(
                self.source,
                value,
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
                value,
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

    fn exception_category(&self, expression: &ast::Expr) -> Option<u32> {
        self.exception_category_with_binding(expression, || self.resolve(expression))
    }

    fn exception_category_with_binding(
        &self,
        expression: &ast::Expr,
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
            Some(Binding::Intrinsic(Intrinsic::ScopedObjectExport(
                "socket.timeout" | "_socket.timeout",
            ))) => exception_kind("TimeoutError"),
            Some(Binding::Intrinsic(Intrinsic::GaiError)) => Some(68),
            Some(Binding::Intrinsic(Intrinsic::Native(key)))
                if crate::netstd::exception_kind(key).is_some() =>
            {
                crate::netstd::exception_kind(key)
            }
            Some(Binding::Intrinsic(Intrinsic::HError)) => Some(72),
            Some(Binding::Intrinsic(Intrinsic::BinasciiError)) => Some(69),
            Some(Binding::Intrinsic(Intrinsic::BinasciiIncomplete)) => Some(70),
            Some(Binding::Intrinsic(Intrinsic::PackageNotFoundError)) => Some(71),
            Some(Binding::Intrinsic(Intrinsic::ZlibError)) => Some(29),
            Some(Binding::Intrinsic(Intrinsic::TomlDecodeError)) => Some(30),
            Some(Binding::Intrinsic(Intrinsic::JsonDecodeError)) => Some(31),
            Some(Binding::Intrinsic(Intrinsic::UnidiffParseError)) => Some(52),
            Some(_) => None,
            None => match expression {
                ast::Expr::Name(name) => exception_kind(name.id.as_str()),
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

    /// A handler may run after any failing operation, before its assignment has
    /// committed. Only incoming definite assignments survive; writes invalidate
    /// incoming optional facts. Finally uses the same conservative entry for all
    /// normal, exceptional, return, and loop exits.
    fn try_statement(
        &mut self,
        try_: &ast::StmtTry,
        output: &mut Vec<Statement>,
    ) -> Result<bool, String> {
        let before = self.assigned.clone();
        let before_facts = self.narrowed.clone();
        let earlier_returns = self.explicit_return;
        let earlier_frame_returns =
            (!try_.finalbody.is_empty()).then(|| self.caller_frame_returns.take());
        let earlier_breaks = if try_.finalbody.is_empty() {
            None
        } else {
            self.take_breaks()
        };
        let outer_body = std::mem::replace(&mut self.in_try_body, true);
        let protected = self.block(&try_.body);
        self.in_try_body = outer_body;
        let (body, body_falls) = protected?;
        let reachable = self.reachable;
        self.reachable &= body_falls;
        let (orelse, else_falls) = self.placed_suite(&try_.orelse)?;
        self.reachable = reachable;
        let mut normal_exit = (body_falls && else_falls).then(|| self.local_state());

        let mut handler_assigned = before.clone();
        // Releasing a definitely bound cursor cannot raise. A handler can only
        // be reached before a trailing deletion of plain locals takes effect.
        let protected_prefix = if let [prefix @ .., ast::Stmt::Delete(last)] = try_.body.as_slice()
            && last.targets.iter().all(ast::Expr::is_name_expr)
        {
            prefix
        } else {
            try_.body.as_slice()
        };
        let (mut deleted, raises) = narrowing::protected_deletions(protected_prefix);
        for name in &deleted {
            if let Some(slot) = self.names.get(name) {
                handler_assigned.remove(slot);
            }
        }
        let mut handler_facts = before_facts.clone();
        let mut assigned = narrowing::assigned_names(&try_.body);
        for name in &assigned {
            if let Some(slot) = self.names.get(name) {
                handler_facts.remove_mut(slot);
                handler_assigned.set_type_source(*slot, self.declared_slots.get(slot).copied());
            }
        }
        let mut handlers = Vec::new();
        for (index, handler) in try_.handlers.iter().enumerate() {
            let ast::ExceptHandler::ExceptHandler(handler) = handler;
            self.assigned = handler_assigned.clone();
            self.narrowed = handler_facts.clone();
            let categories = if self.registered.is_some() {
                None
            } else if let Some(target) = &handler.type_ {
                let expressions = if let ast::Expr::Tuple(tuple) = &**target {
                    tuple.elts.as_slice()
                } else {
                    std::slice::from_ref(&**target)
                };
                let mut kinds = Vec::with_capacity(expressions.len());
                for expression in expressions {
                    if let Some(kind) = self
                        .exception_category(expression)
                        .or_else(|| self.fixed_testcase_failure_kind(expression))
                    {
                        kinds.push(kind);
                        continue;
                    }
                    match self.resolve(expression) {
                        Some(Binding::RegisteredClass(site))
                            if self.graph.session.is_exception_declaration(site) => {}
                        Some(Binding::Intrinsic(Intrinsic::ScopedObjectExport(
                            name @ ("_pickle.PickleError"
                            | "_pickle.PicklingError"
                            | "_pickle.UnpicklingError"
                            | "lzma.LZMAError"),
                        ))) => return Err(self.scoped_builtin_error(name, expression)),
                        _ => {
                            return Err(error(
                                self.source,
                                expression,
                                "exception handlers require fixed builtin categories",
                            ));
                        }
                    }
                }
                (kinds.len() == expressions.len()).then_some(kinds)
            } else {
                if index + 1 != try_.handlers.len() {
                    return Err(error(self.source, handler, "a bare handler must be last"));
                }
                None
            };
            let matcher = if let Some(kinds) = categories {
                if self.fixed_sites.is_some()
                    && handler.name.is_none()
                    && let [kind] = kinds.as_slice()
                    && let Some(name) = handler.type_.as_deref().and_then(ast::Expr::as_name_expr)
                    && !ruff_python_stdlib::identifiers::is_mangled_private(name.id.as_str())
                {
                    ir::ExceptionMatcher::WrittenCategory(*kind, name.range(), name.id.clone())
                } else {
                    ir::ExceptionMatcher::Categories(kinds)
                }
            } else {
                registered::exception_matcher(handler, try_.is_star, |class, _| {
                    if self.registered.is_some() {
                        return self.expr(class);
                    }
                    // Continue checking the handler body. Its class operand needs a Python frame.
                    self.require_registered_operation(class)?;
                    Ok(Expr::unrepresented())
                })?
            };
            let name = handler
                .name
                .as_ref()
                .map(|name| {
                    let (ty, kinds) = match &matcher {
                        ir::ExceptionMatcher::Categories(kinds) => {
                            (Type::Exception, kinds.as_slice())
                        }
                        _ => (Type::PythonObject, &[][..]),
                    };
                    let slot = self.declare(name.as_str(), ty, handler)?;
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
            let caught = name.zip(handler.name.as_ref()).and_then(|(slot, target)| {
                let ir::ExceptionMatcher::Categories(kinds) = &matcher else {
                    return None;
                };
                Some((slot, target, kinds))
            });
            if caught.is_some() || !try_.finalbody.is_empty() {
                let writes = narrowing::assigned_names(&handler.body);
                if let Some((slot, target, kinds)) = caught
                    && !writes.contains(target.as_str())
                {
                    self.caught_exceptions.push(CaughtException {
                        slot,
                        builtin_class: Self::directly_raised_builtin(&body, kinds),
                        fields: processes::process_error_view(raises, &body, self.types, kinds),
                    });
                }
                if !try_.finalbody.is_empty() {
                    assigned.extend(writes);
                }
            }
            let (handler_body, falls) = self.placed_suite(&handler.body)?;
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

        if try_.finalbody.is_empty() {
            self.assigned = normal_assigned;
            self.narrowed = normal_facts;
            self.explicit_return |= earlier_returns;
            return Ok(finish(self, (Vec::new(), true)));
        }
        self.assigned = before;
        self.narrowed = before_facts;
        deleted.extend(narrowing::deleted_names(
            &try_.body[protected_prefix.len()..],
        ));
        assigned.extend(narrowing::assigned_names(&try_.orelse));
        deleted.extend(narrowing::deleted_names(&try_.orelse));
        for handler in &try_.handlers {
            let ast::ExceptHandler::ExceptHandler(handler) = handler;
            deleted.extend(narrowing::deleted_names(&handler.body));
            if let Some(name) = &handler.name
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
        // Cleanup may replace a value written on any protected return. Only
        // a fresh normal exit can establish its value beyond this point.
        self.caller_frame_returns = earlier_frame_returns.flatten();
        let protected_returns = std::mem::replace(&mut self.explicit_return, earlier_returns);
        let outer_finally = std::mem::replace(&mut self.in_finally, true);
        let final_result = self.placed_suite(&try_.finalbody);
        self.in_finally = outer_finally;
        let (finalbody, final_falls) = final_result?;
        self.explicit_return |= final_falls && protected_returns;
        let deleted = narrowing::deleted_names(&try_.finalbody);
        if final_falls && let Some(mut pending) = pending_breaks {
            let final_state = self.local_state();
            let written = narrowing::assigned_names(&try_.finalbody)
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
        suite: &[ast::Stmt],
        output: Option<&mut Vec<Statement>>,
        imports: bool,
    ) -> Result<bool, String> {
        let outer = std::mem::replace(&mut self.suite_imports, imports);
        let result = self.lower_block(suite, output);
        self.suite_imports = outer;
        result
    }

    fn if_chain(
        &mut self,
        branch: &ast::StmtIf,
        mut arm: Option<&mut Vec<Statement>>,
    ) -> Result<bool, String> {
        let clauses = &branch.elif_else_clauses;
        let conditions =
            statements::if_clauses(branch).map_while(|(test, body)| Some((test?, body)));
        let mut remaining_imports = self.suite_imports;
        let mut else_field = None;
        let mut joined = None;
        let mut falls_at_cutoff = None;
        let mut exit_fixed = false;
        let mut settled_exit = false;
        let mut last_test = branch.test.as_ref();
        for (index, (test, body)) in conditions.enumerate() {
            // A literal true takes the remaining suites' import paths.
            let imports = match test.as_boolean_literal_expr() {
                Some(literal) => literal.value && std::mem::take(&mut remaining_imports),
                None => remaining_imports,
            };
            last_test = test;
            self.branch_layouts(body, &clauses[index..])?;
            // A name that an import binds is a module, never None.
            let module_test = self.module_none_test(test);
            let condition = match module_test {
                Some(truth) => Expr::boolean(truth),
                None => self.condition(test)?,
            };
            if let Some(sites) = &mut self.fixed_sites {
                sites.wrapped_operand(test, test.range(), &condition);
            }
            let known = self.instance_condition(&condition);
            // A test of a value that is always None, or never None, selects its suite
            // for the whole program. The other suite never runs and is not compiled:
            // it may use the value in ways only the other outcome allows.
            let settled = module_test.or_else(|| none_identity(test, &condition));
            if self.graph.reachable_only()
                && let Some(taken) = known
                && let [other] = clauses.as_slice()
                && other.test.is_none()
                && let Some(names) = literal_binding_names(body)
                && literal_binding_names(&other.body) == Some(names)
            {
                // Both suites declare exactly these locals. The dead constants
                // cannot constrain the slots initialized by the reachable suite.
                self.apply_facts(test, taken);
                let selected = if taken { body } else { &other.body };
                // A type test can still evaluate a call or raise on its operand.
                if let Some(body) = arm.as_deref_mut() {
                    body.push(Statement::Expr(condition));
                }
                return self.lower_block(selected, arm);
            }
            let before = self.local_state();
            self.apply_facts(test, true);
            let view = if self.registered.is_none()
                && known == Some(false)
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
            self.guard_return_field(body, records::present_field(&condition, true));
            // In a reachable-only profile, an impossible compatibility guard's
            // expression-only body contains no local declarations to preserve.
            if clauses
                .get(index)
                .is_some_and(|clause| clause.test.is_none())
            {
                else_field = records::present_field(&condition, false);
            }
            let yes = arm.take().map(|output| {
                let (yes, no) = statements::push_if(output, condition);
                arm = Some(no);
                yes
            });
            let yes = if settled == Some(false)
                || self.graph.reachable_only()
                    && known == Some(false)
                    && body.iter().all(|stmt| matches!(stmt, ast::Stmt::Expr(s) if narrowing::expression_assignments(&s.value).is_empty()))
            {
                Ok(false)
            } else {
                if view.is_some() {
                    // Evaluate the original condition. The selected layout cannot enter
                    // this suite, but every written statement still gets checked.
                    let sites = self.fixed_sites.take();
                    let result = self.lower_if_suite(body, None, imports);
                    self.fixed_sites = sites;
                    result
                } else {
                    self.lower_if_suite(body, yes, imports)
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
            self.apply_facts(test, false);
            if known == Some(true) {
                // Later clauses are still checked. Their facts matter for checking
                // dead code only when this prefix has no normal exit of its own.
                falls_at_cutoff.get_or_insert(joined.is_some());
                exit_fixed = joined.is_some();
            }
            if settled == Some(true) {
                settled_exit = true;
                break;
            }
        }
        let no_falls = if settled_exit {
            false
        } else if let Some(tail) = clauses.last().filter(|c| c.test.is_none()) {
            let guards = self.present_fields.len();
            self.enter_namespace_guards(last_test, false, &tail.body);
            self.guard_return_field(&tail.body, else_field);
            let result = self.lower_if_suite(&tail.body, arm, remaining_imports);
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
        if settled_exit && !falls {
            // What follows in this block never runs either.
            self.absent_import = true;
        }
        Ok(falls)
    }

    /// The value of `name is None` or `name is not None` when a module-level import
    /// binds `name` to a module and nothing local shadows it.
    fn module_none_test(&self, test: &ast::Expr) -> Option<bool> {
        let (operand, is_none) = none_test(test)?;
        let name = operand.as_name_expr()?;
        if self.names.contains_key(name.id.as_str()) {
            return None;
        }
        matches!(
            self.graph.resolve(self.module, operand)?,
            Binding::Module(_) | Binding::IntrinsicModule(_)
        )
        .then_some(!is_none)
    }

    /// A call or expression can supply its own concrete collection layout.
    fn rebindable_container(&self, ty: Type) -> bool {
        ty == Type::Bytes
            || self.types.element(ty).is_some()
            || self.types.set_element(ty).is_some()
    }

    /// Record fresh, unannotated function locals, including tuple-unpacking targets.
    fn remember_inferred_container(&mut self, slot: usize) {
        if !self.module_scope
            && self.block_depth == 1
            && self.local_functions.is_empty()
            && self.rebindable_container(self.locals[slot])
        {
            self.inferred_containers.insert(slot);
        }
    }

    /// Bind following source reads to the replacement slot.
    fn replacement_slot(&mut self, name: &str, old: usize, ty: Type) -> usize {
        let slot = self.hidden(ty);
        if self.inferred_containers.remove(&old) {
            self.inferred_containers.insert(slot);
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

    /// An unannotated local without a definite binding can hold either branch’s Python value.
    fn can_widen_unbound_python_local(&self, slot: usize) -> bool {
        self.frame_arguments == FrameArguments::Python
            && self
                .registered_local_start
                .is_some_and(|first| slot >= first)
            && !self.declared_slots.contains_key(&slot)
            && !self.assigned.contains(&slot)
            && self.loop_breaks.is_empty()
    }

    fn stored_name(&self, name: &str) -> Option<usize> {
        self.names
            .get(name)
            .copied()
            .filter(|slot| !self.unstored_targets.contains(slot))
    }

    fn assign(
        &mut self,
        target: &ast::Expr,
        value: Expr,
        output: Option<&mut Vec<Statement>>,
    ) -> Result<(), String> {
        let ast::Expr::Name(name) = target else {
            return Err(error(
                self.source,
                target,
                "local assignment requires a name",
            ));
        };
        let existing = self.stored_name(name.id.as_str());
        let value = if let Some(slot) = existing {
            // A pulled object replaces the value in the same unannotated Python
            // binding. An empty loop leaves its previous value there.
            if value.ty == Type::PythonObject
                && self.locals[slot] != Type::PythonObject
                && !self.declared_slots.contains_key(&slot)
                && self.registered_local_start.map_or_else(
                    || self.graph.modules[self.module].is_program_source(),
                    // On a backedge earlier fixed-layout reads can execute again.
                    |first| {
                        slot >= first && self.block_depth == 1
                            || self.can_widen_unbound_python_local(slot)
                    },
                )
            {
                if self.registered_local_start.is_none() {
                    self.require_registered_operation(target)?;
                }
                self.locals[slot] = Type::PythonObject;
            }
            self.check_word_store(slot, &value, target)?;
            self.coerce(value, self.locals[slot], target)
                .or_else(|failure| self.widen_inferred_store(target, target, failure))?
        } else if let Some(word) = self.carried_word(&value) {
            // The local holds the word itself, with the members the value can be.
            word
        } else if let Some(partial) = self.types.partial_function(value.ty) {
            // Different partials can share a call signature without sharing a capture frame.
            self.coerce(value, partial.callable, target)?
        } else if let Some(&nullable) = self.nullable_assignments.get(name.id.as_str())
            && (value.ty == Type::None || self.types.payload(nullable) == Some(value.ty))
        {
            self.coerce(value, nullable, target)?
        } else if value.ty == Type::None
            && !self.module_scope
            && self.graph.modules[self.module].is_program_source()
            && let Some(payload) = self
                .graph
                .session
                .inferred_optional_payload(self.module, target)
        {
            self.coerce(value, self.types.optional(payload), target)?
        } else if let Some(signature) = self.types.method_signature(value.ty) {
            self.coerce(value, signature, target)?
        } else {
            Self::inferred_stream(value)
        };
        let slot =
            self.declare_binding(name.id.as_str(), value.ty, target, existing.is_some(), None)?;
        if existing.is_none() {
            self.remember_inferred_container(slot);
        } else if let Some(&declaration) = self.declared_slots.get(&slot) {
            self.declare_container(&value, declaration, target);
        }
        self.assigned_value(slot, &value);
        if let Some(output) = output {
            let value = if self.registered.is_some() && value.ty == Type::PythonObject {
                let scalar =
                    registered::store_types(self.graph, self.module).declared_store(target);
                registered::checked_local_scalar(scalar, value)
            } else {
                value
            };
            output.push(Statement::Assign(slot, value));
        }
        Ok(())
    }

    fn integer_operand(&self, op: ast::Operator, value: Expr, other: Type) -> Expr {
        // Arithmetic on an IntEnum member is arithmetic on its integer.
        let value = if matches!(
            other,
            Type::Int | Type::Bool | Type::Float | Type::IntEnum(_)
        ) {
            Self::enum_integer(value)
        } else {
            value
        };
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

    /// `left | right`, `left & right` or `left - right` of two sets with one member
    /// type. The result has the left operand's class.
    fn set_algebra(&mut self, op: ast::Operator, left: Expr, right: Expr, member: Type) -> Expr {
        let frozen = self.types.frozen_set_element(left.ty).map(|_| left.ty);
        let set = self.types.set(member);
        let combined = |builtin, left, right| Expr {
            ty: set,
            kind: ExprKind::Builtin(builtin, vec![left, right]),
        };
        let result = match op {
            ast::Operator::Sub => combined(Builtin::KeyDifference, left, right),
            ast::Operator::BitAnd => combined(Builtin::KeyIntersection, left, right),
            ast::Operator::BitXor => {
                // The members of exactly one operand: the left's own, then the right's own.
                let (first, second) = (self.hidden(left.ty), self.hidden(right.ty));
                let own = |of, other| {
                    combined(Builtin::KeyDifference, self.local(of), self.local(other))
                };
                Expr {
                    ty: set,
                    kind: ExprKind::Scope {
                        body: vec![
                            Statement::Assign(first, left),
                            Statement::Assign(second, right),
                        ],
                        value: Box::new(combined(
                            Builtin::KeyUnion,
                            own(first, second),
                            own(second, first),
                        )),
                        clear: vec![second, first],
                    },
                }
            }
            _ => combined(Builtin::KeyUnion, left, right),
        };
        match frozen {
            Some(ty) => Self::frozen(result, ty),
            None => result,
        }
    }

    /// The operands of `values.insert(index, value)`, kept out of the frame of the method lowering.
    fn list_insert_operands(
        &mut self,
        call: &ast::ExprCall,
        receiver: &Expr,
        element: Type,
        args: &mut Vec<Expr>,
    ) -> Result<(), String> {
        self.keep_module_list_layout(receiver);
        args.push(self.integer_index(&call.arguments.args[0])?);
        let arg = &call.arguments.args[1];
        args.push(
            if let Some(owner) = self.inferred_storage(receiver)
                && !self.checked_call_contracts
            {
                self.inserted_operand(&owner, false, arg, element)?
            } else {
                self.expr_expected(arg, element)?
            },
        );
        Ok(())
    }

    fn binary_operation(&mut self, binary: &ast::ExprBinOp) -> Result<Expr, String> {
        let arithmetic = matches!(
            binary.op,
            ast::Operator::Div | ast::Operator::Add | ast::Operator::Sub | ast::Operator::Mult
        );
        if arithmetic {
            self.admit_float_sums([&*binary.left, &*binary.right]);
        }
        let (left, right) = if matches!(
            binary.op,
            ast::Operator::BitOr | ast::Operator::BitAnd | ast::Operator::Sub | ast::Operator::BitXor
        ) {
            let (left, left_key) = self.union_operand(&binary.left)?;
            let (right, right_key) = self.union_operand(&binary.right)?;
            if let (Some(left_key), Some(right_key)) = (left_key, right_key) {
                if self.registered_local_start.is_some()
                    && self.types.sets_with_object_keys(left.ty, right.ty)
                {
                    return Ok(registered::values::binary(
                        binary,
                        Type::PythonObject,
                        left,
                        right,
                        None,
                    ));
                }
                self.expect(left_key, right_key, binary)?;
                return Ok(self.set_algebra(binary.op, left, right, left_key));
            }
            (left, right)
        } else {
            (self.expr(&binary.left)?, self.expr(&binary.right)?)
        };
        if arithmetic && binary.op != ast::Operator::Div {
            self.float_sum_operands(&binary.left, &left, &binary.right, &right)?;
        }
        // Scalar arithmetic keeps both operands in the checked operation. The
        // registered emitter guards their actual handles, including subclasses.
        // Power has a distinct fixed operation selected from the exponent.
        if binary.op != ast::Operator::Pow
            && matches!(left.ty, Type::Int | Type::Float)
            && matches!(right.ty, Type::Int | Type::Float)
        {
            return self.binary_operands(binary, left, right);
        }
        if let Some(value) = self.special_binary(binary.op, false, &left, &right, binary)? {
            return Ok(value);
        }
        let type_union = binary.op == ast::Operator::BitOr
            && matches!(
                (left.ty, right.ty),
                (Type::BuiltinClass, Type::BuiltinClass | Type::None)
                    | (Type::None, Type::BuiltinClass)
            );
        let ty = if left.ty == Type::PythonObject || right.ty == Type::PythonObject || type_union {
            if self.registered.is_none() {
                return Err(self.classified_error(
                    Kind::ScopedObject,
                    binary,
                    "binary operation requires Python object dispatch",
                ));
            }
            Type::PythonObject
        } else {
            if self.registered.is_none() {
                return self.binary_operands(binary, left, right);
            }
            // Other fixed layouts can convert operands or select a builtin. Check the
            // contract and keep the original handles for the Python operation.
            self.binary_operands(binary, left.clone(), right.clone())?
                .ty
        };
        Ok(registered::values::binary(
            binary,
            ty,
            left,
            right,
            Some(self.graph.session.operand_types(self.module)),
        ))
    }

    fn binary_operands(
        &mut self,
        binary: &ast::ExprBinOp,
        mut left: Expr,
        mut right: Expr,
    ) -> Result<Expr, String> {
        if binary.op == ast::Operator::Mod
            && left.ty == Type::Str
            && self.types.element(right.ty) == Some(Type::ObjectValue)
            && let Some((pack, _)) = &self.positional_pack
            && binary
                .right
                .as_name_expr()
                .is_some_and(|name| name.id.as_str() == pack)
        {
            return Ok(Expr {
                ty: Type::Str,
                kind: ExprKind::Builtin(Builtin::PercentFormat, vec![left, right]),
            });
        }
        if binary.op == ast::Operator::Add
            && (self.types.payload(left.ty) == Some(Type::Int)
                || self.types.payload(right.ty) == Some(Type::Int))
            && self.types.payload(left.ty).unwrap_or(left.ty) == Type::Int
            && self.types.payload(right.ty).unwrap_or(right.ty) == Type::Int
        {
            return Ok(self.nullable_int_sum(left, right));
        }
        if binary.op == ast::Operator::Mod
            && left.ty == Type::Calendar(ir::CalendarType::Delta)
            && right.ty == left.ty
        {
            return Err(self.object_runtime_export("timedelta remainder", binary));
        }
        if let (Type::Calendar(first), Type::Calendar(second)) = (left.ty, right.ty) {
            if binary.op == ast::Operator::Sub
                && first == ir::CalendarType::Date
                && second == ir::CalendarType::Date
            {
                return Err(self.object_runtime_export("date difference", binary));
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
        if binary.op == ast::Operator::Mod
            && matches!(left.ty, Type::Str | Type::StrLiteral(_))
            && matches!(right.ty, Type::Str | Type::StrLiteral(_))
        {
            left = Self::string_value(left);
            right = Self::string_value(right);
        }
        if binary.op == ast::Operator::Add
            && left.ty == Type::JsonValue
            && right.ty == Type::JsonValue
        {
            return Ok(json::add(left, right));
        }
        if binary.op == ast::Operator::Add
            && matches!(left.ty, Type::Str | Type::StrEnum(_) | Type::StrLiteral(_))
            && matches!(right.ty, Type::Str | Type::StrEnum(_) | Type::StrLiteral(_))
        {
            left = Self::string_value(left);
            right = Self::string_value(right);
        }
        if binary.op == ast::Operator::Div && (left.ty.is_path() || right.ty.is_path()) {
            let value = self.path_join(left, right, binary)?;
            return Ok(self.expression_at(binary.range(), value));
        }
        if binary.op == ast::Operator::Add && self.types.element(left.ty).is_some() {
            if matches!(&left.kind, ExprKind::List(items) if items.is_empty())
                && self.types.element(right.ty).is_some()
            {
                left.ty = right.ty;
            } else if matches!(&right.kind, ExprKind::List(items) if items.is_empty()) {
                right.ty = left.ty;
            }
            self.expect(left.ty, right.ty, binary)?;
        }
        if self.types.is_counter(left.ty) && self.types.is_counter(right.ty) {
            return self.counter_math(binary.op, left, right, false, binary);
        }
        self.binary_expr(binary.op, left, right, binary)
    }

    fn binary_expr(
        &mut self,
        op: ast::Operator,
        left: Expr,
        right: Expr,
        node: &impl Ranged,
    ) -> Result<Expr, String> {
        if matches!(op, ast::Operator::Add | ast::Operator::Mult)
            && [left.ty, right.ty]
                .into_iter()
                .any(|ty| matches!(ty, Type::Class(id) if self.decimal_class(id)))
        {
            return Err(self.scoped_builtin_error("Decimal arithmetic", node));
        }
        if op == ast::Operator::Add
            && (left.ty == Type::ByteArray || right.ty == Type::ByteArray)
            && matches!(left.ty, Type::Bytes | Type::ByteArray)
            && matches!(right.ty, Type::Bytes | Type::ByteArray)
        {
            // The sum joins the bytes both hold now and has the type of the left one.
            let array = left.ty == Type::ByteArray;
            let sum = self.binary_expr(op, Self::held_bytes(left), Self::held_bytes(right), node)?;
            return Ok(if array { self.bytearray_copy(sum) } else { sum });
        }
        if op == ast::Operator::Mod
            && let Some(formatted) = single_dispatch::format_argument(self.types, &left, &right)
        {
            return Ok(formatted);
        }
        if op == ast::Operator::Mod && left.ty == Type::Bytes {
            // The object runtime formats the bytes after the rest of the program type-checks.
            let error = self.scoped_builtin_error("bytes percent formatting", node);
            self.defer_object_error(&error);
            return Ok(Expr {
                ty: Type::Bytes,
                kind: ExprKind::Builtin(Builtin::PercentFormat, vec![left, right]),
            });
        }
        if op == ast::Operator::Mod
            && left.ty == Type::Str
            && (matches!(right.ty, Type::Int | Type::Str)
                || self.types.percent_tuple(right.ty)
                || (matches!(right.ty, Type::Dict(_))
                    && self.types.mapping(right.ty) == Some((Type::Str, Type::ObjectValue))))
        {
            return Ok(Expr {
                ty: Type::Str,
                kind: ExprKind::Builtin(Builtin::PercentFormat, vec![left, right]),
            });
        }
        if op == ast::Operator::Pow {
            let (operation, ty) = self.integer_power(&left, &right, false, node)?;
            return Ok(Expr {
                ty,
                kind: ExprKind::Builtin(
                    operation,
                    vec![powers::integer(left), powers::integer(right)],
                ),
            });
        }
        let left = self.integer_operand(op, left, right.ty);
        let right = self.integer_operand(op, right, left.ty);
        let (op, ty) = self.binary_op(op, left.ty, right.ty, node)?;
        let value = Expr {
            ty,
            kind: ExprKind::Binary(op, Box::new(left), Box::new(right)),
        };
        Ok(self.expression_at(node.range(), value))
    }

    fn binary_op(
        &self,
        op: ast::Operator,
        left: Type,
        right: Type,
        node: &impl Ranged,
    ) -> Result<(Binary, Type), String> {
        if op == ast::Operator::BitXor
            && [left, right]
                .into_iter()
                .any(|ty| matches!(ty, Type::Set(_) | Type::FrozenStrings))
        {
            return Err(self.object_builtin_error("set binary operator", node));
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
            return Ok((op, Type::Int));
        }
        if op == ast::Operator::Mult {
            if matches!(left, Type::Deque(_)) || matches!(right, Type::Deque(_)) {
                return Err(self.object_builtin_error("collections.deque repetition", node));
            }
            if let Some(sequence) = Type::repeated_sequence(left, right) {
                return Ok((Binary::Multiply, sequence));
            }
        }
        if op == ast::Operator::Add {
            if matches!(left, Type::Deque(_)) {
                return Err(self.object_builtin_error("collections.deque concatenation", node));
            }
            if left == right
                && (matches!(left, Type::Str | Type::Bytes) || self.types.element(left).is_some())
            {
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
        Ok((op, result))
    }

    /// MIME module tables are rebound by init(). Qualified loads and stores
    /// use the same owned state fields as the bundled implementation.
    fn mime_attribute(
        &self,
        attr: &ast::ExprAttribute,
        binding: Option<Binding>,
    ) -> Option<ast::ExprAttribute> {
        let Binding::Module(module) = binding? else {
            return None;
        };
        if !self.graph.modules[module].is_bundled("mimetypes")
            || !matches!(
                attr.attr.as_str(),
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
        let mut state = attr.clone();
        state.attr.id = "_state".into();
        state.ctx = ast::ExprContext::Load;
        let mut field = attr.clone();
        field.value = Box::new(ast::Expr::Attribute(state));
        Some(field)
    }

    fn tracks_called_bindings(&self) -> bool {
        self.module_scope
            && (self.globals.registered_initializers || self.module == self.graph.entry)
    }

    fn expr(&mut self, expression: &ast::Expr) -> Result<Expr, String> {
        self.expr_for(expression, ResultUse::Fixed)
    }

    fn expr_for(&mut self, expression: &ast::Expr, result: ResultUse<'_>) -> Result<Expr, String> {
        // Resolve a closed callee before evaluating arguments that can replace it.
        let python_call = self.tracks_called_bindings()
            && expression
                .as_call_expr()
                .is_some_and(|call| !self.closed_passive_call(call));
        let checked = self.typed_expr_for(expression, result);
        if python_call {
            self.invalidate_called_bindings(expression, &checked);
        }
        let value = checked?;
        if matches!(value.ty, Type::StrLiteral(_)) {
            return Ok(literals::view(value, Type::Str));
        }
        Ok(value)
    }

    fn object_runtime_export(&self, name: &str, node: &impl Ranged) -> Failure {
        self.graph.needs_object_runtime.set(true);
        self.object_export_error(name, node)
    }

    fn object_builtin_error(&self, name: &str, node: &impl Ranged) -> Failure {
        self.graph.needs_object_runtime.set(true);
        self.scoped_builtin_error(name, node)
    }

    fn boxed_builtin_callable(&self, expression: &ast::Expr) -> Option<&'static str> {
        ["bin", "exec", "hex", "oct"]
            .into_iter()
            .find(|name| self.unshadowed_builtin(expression, name))
    }

    fn object_builtin_error_with_checked_calls(&self, name: &str, node: &impl Ranged) -> Failure {
        self.graph
            .check_fallback_calls
            .set(crate::analysis::FallbackCalls::FunctionBodies);
        self.object_builtin_error(name, node)
    }

    fn unsupported_comparison(&self, expression: &ast::Expr, left: Type, right: Type) -> Failure {
        if left == Type::PythonObject || right == Type::PythonObject {
            // The checked Python operation owns comparisons without a fixed operand layout.
            self.scoped_builtin_error("comparing Python objects", expression)
        } else {
            error(
                self.source,
                expression,
                "unsupported comparison for these types",
            )
        }
    }

    /// Select the object provider only when this precise diagnostic reaches the driver.
    fn scoped_builtin_error(&self, name: &str, node: &impl Ranged) -> Failure {
        self.object_export_error(name, node)
            .classify(Kind::ScopedObject)
    }

    fn object_export_error(&self, name: &str, node: &impl Ranged) -> Failure {
        self.classified_error(
            Kind::Object,
            node,
            &format!("{name} requires native Python object operations"),
        )
    }

    fn boxed_descriptor(&self, expression: &ast::Expr) -> Option<&'static str> {
        use ty_python_semantic::types::KnownClass;

        if let ast::Expr::Attribute(attribute) = expression
            && attribute.attr.as_str() == "__hash__"
            && self
                .graph
                .session
                .is_known_class(self.module, &attribute.value, KnownClass::Str)
        {
            return Some("str.__hash__");
        }
        if let ast::Expr::Attribute(attribute) = expression
            && let Some((method, class, ty)) = match attribute.attr.as_str() {
                "isprintable" => Some(("str.isprintable", KnownClass::Str, Type::Str)),
                "partition" => Some(("bytes.partition", KnownClass::Bytes, Type::Bytes)),
                "rjust" => Some(("bytes.rjust", KnownClass::Bytes, Type::Bytes)),
                _ => None,
            }
            && (self
                .graph
                .session
                .is_known_class(self.module, &attribute.value, class)
                || self
                    .graph
                    .session
                    .scalar_type(self.module, &attribute.value)
                    == Some(ty))
        {
            return Some(method);
        }
        self.graph.boxed_pattern_method(self.module, expression)
    }

    fn typed_expr(&mut self, expression: &ast::Expr) -> Result<Expr, String> {
        self.typed_expr_for(expression, ResultUse::Fixed)
    }

    fn typed_expr_for(
        &mut self,
        expression: &ast::Expr,
        result: ResultUse<'_>,
    ) -> Result<Expr, String> {
        self.with_expression_site(expression, |checker| {
            match checker.lower_expression(expression, result) {
                Err(failure) if checker.missing_operation(&failure) => Ok(Expr::unrepresented()),
                // Fixed operations on an erased value take the boxed view; the
                // operations that understand the universal word read it back.
                Ok(value) if value.ty == Type::Dyn => Ok(Self::dyn_object_view(value)),
                result => result,
            }
        })
    }

    fn with_expression_site(
        &mut self,
        expression: &ast::Expr,
        lower: impl FnOnce(&mut Self) -> Result<Expr, String>,
    ) -> Result<Expr, String> {
        self.with_fixed_site(expression.range(), |checker| {
            let value = lower(checker)?;
            if let Some(sites) = &mut checker.fixed_sites
                && matches!(
                    (expression, &value.kind),
                    (ast::Expr::List(_), ExprKind::List(_))
                        | (
                            ast::Expr::Subscript(_),
                            ExprKind::Builtin(Builtin::ListGet(_), _)
                        )
                        | (ast::Expr::Tuple(_), ExprKind::Tuple(_))
                        | (ast::Expr::Dict(_), ExprKind::Dict(_))
                        | (ast::Expr::Named(_), ExprKind::Bind(_, _))
                        | (
                            ast::Expr::FString(_),
                            ExprKind::Builtin(Builtin::FormatJoin, _)
                        )
                )
            {
                sites.checked_expression(expression.range(), &value);
            }
            Ok(value)
        })
    }

    /// Place an original callee in the Python scope already selected for the checked FILE tail.
    fn placing_module_call(&self, call: &ast::ExprCall) -> bool {
        self.placement_only
            && self.module_scope
            && self.namespace.is_none()
            && self
                .fixed_sites
                .as_ref()
                .is_some_and(|sites| sites.site_at(call.range()).is_some())
            && self
                .graph
                .session
                .operand_types(self.module)
                .is_original_operand(&call.func)
    }

    /// Keep the written range on the checked expression that produced it.
    fn expression_at(&mut self, range: TextRange, value: Expr) -> Expr {
        if let Some(sites) = &mut self.fixed_sites {
            sites.checked_expression(range, &value);
        }
        value
    }

    /// Record the operation that an ordinary source operand produced for this statement.
    fn statement_at(&mut self, operand: &ast::Expr, statement: Statement) -> Statement {
        if let Some(sites) = &mut self.fixed_sites {
            sites.statement(operand.range(), &statement);
        }
        statement
    }

    fn with_fixed_site<T>(
        &mut self,
        range: TextRange,
        lower: impl FnOnce(&mut Self) -> Result<T, String>,
    ) -> Result<T, String> {
        let parent = self
            .fixed_sites
            .as_mut()
            .and_then(|sites| sites.enter(range));
        let value = lower(self)?;
        self.leave_fixed_site(parent);
        Ok(value)
    }

    fn leave_fixed_site(&mut self, parent: Option<fixed_body_source::PendingSite>) {
        if let Some(sites) = &mut self.fixed_sites
            && !sites.leave(parent)
            && let Some(partial) = self.fixed_sites.take()
            && let Some(saved) = &mut self.settled_attributes
        {
            **saved = partial.attributes;
        }
    }

    fn lower_expression(
        &mut self,
        expression: &ast::Expr,
        result: ResultUse<'_>,
    ) -> Result<Expr, String> {
        if let Some(value) = self.live_module_binding(expression) {
            return Ok(value);
        }
        if let Some(slot) = self.member_field(expression) {
            return Ok(self.read_local(slot));
        }
        if matches!(
            expression,
            ast::Expr::ListComp(_) | ast::Expr::SetComp(_) | ast::Expr::DictComp(_)
        ) {
            let value = self.comprehension(expression, None)?;
            return Ok(if let Some(module) = self.registered {
                module
                    .operands(self.source, self.graph.python_optimization())
                    .located(expression, value)
            } else {
                value
            });
        }
        if let Some(literals) = self.registered {
            if let Some(value) = self.registered_operand(expression, literals, result)? {
                return Ok(value);
            }
            // The public registered operand selector owns the receiver and call proof.
            // Continue checking the source even when this activation cannot emit the operation.
            self.require_registered_operation(expression)?;
        }
        self.fixed_expr(expression)
    }

    fn can_mix_list_items(&self, left: Type, right: Type) -> bool {
        !self.module_scope
            && matches!(left, Type::Int | Type::Str)
            && matches!(right, Type::Int | Type::Str)
    }

    /// Check the current operation with its ordinary layout rules. Children still use their
    /// selected calling convention, including registered functions and Python values.
    fn fixed_expr(&mut self, expression: &ast::Expr) -> Result<Expr, String> {
        self.selected_operation(expression)
    }

    fn fixed_operation(&mut self, expression: &ast::Expr) -> Result<Expr, String> {
        if let Some(method) = self.boxed_descriptor(expression) {
            return Err(self.scoped_builtin_error(method, expression));
        }
        let base_binding = expression
            .as_attribute_expr()
            .and_then(|attr| self.resolve(&attr.value));
        if let ast::Expr::Attribute(attribute) = expression
            && let Some(field) = self.mime_attribute(attribute, base_binding)
        {
            return self.typed_expr(&ast::Expr::Attribute(field));
        }
        if let Some(name) = self.unbound_assert_root(expression) {
            return self.omitted_assert_read(name, None, expression);
        }
        // Calls and binary operators recursively check their operands. Keep
        // the large general expression frame off both paths in debug builds.
        match expression {
            ast::Expr::Name(name) if self.shadowing_locals.contains(name.id.as_str()) => {
                self.read_name_slot(expression, name.id.as_str(), self.names[name.id.as_str()])
            }
            ast::Expr::Call(call) => {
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
            ast::Expr::BinOp(binary) => self.binary_operation(binary),
            _ => self.non_call_expr(expression, base_binding),
        }
    }

    fn read_name_slot(
        &mut self,
        expression: &ast::Expr,
        name: &str,
        slot: usize,
    ) -> Result<Expr, String> {
        if self.reachable && !self.assigned.contains(&slot) {
            if let Some(&flag) = self.bound_flags.get(name) {
                self.graph
                    .checked_unbound_local_read(self.module, expression.range());
                return Ok(match flag {
                    Some(flag) => self.checked_bound_read(slot, flag, name),
                    None => self.local(slot),
                });
            }
            return Err(error(
                self.source,
                expression,
                "local may be uninitialized on this path",
            ));
        }
        if let Some(ValueSource::FrameBinding(_)) = self.assigned.value_source(slot) {
            self.require_registered_operation(expression)?;
            return Ok(self.local(slot));
        }
        let value = self.container_read(self.read_local(slot), expression)?;
        if let Some(sites) = &mut self.fixed_sites
            && matches!(value.kind, ExprKind::Local(read) if read == slot)
            && value.ty == self.locals[slot]
        {
            sites.checked_expression(expression.range(), &value);
        }
        Ok(value)
    }

    fn check_module_member(
        &self,
        expression: &ast::Expr,
        binding: Option<Binding>,
        receiver: impl FnOnce(&ast::Expr) -> Option<Binding>,
    ) -> Result<(), String> {
        if binding.is_none()
            && self.inference.is_none()
            && self.graph.modules[self.module].is_program_source()
            && let ast::Expr::Attribute(attribute) = expression
            && let ast::Expr::Name(module) = &*attribute.value
            && let Some(Binding::IntrinsicModule(target)) = receiver(&attribute.value)
            && !(target == crate::modules::IntrinsicModule::Importlib
                && matches!(attribute.attr.as_str(), "machinery" | "metadata" | "util"))
            && self
                .graph
                .session
                .missing_module_member(self.module, expression, attribute)
        {
            return Err(error(
                self.source,
                expression,
                &format!(
                    "unsupported module member `{}.{}`",
                    module.id, attribute.attr
                ),
            ));
        }
        Ok(())
    }

    /// Keep the large general frame off recursive left- and right-hand arithmetic.
    fn non_call_expr(
        &mut self,
        expression: &ast::Expr,
        base_binding: Option<Binding>,
    ) -> Result<Expr, String> {
        if let Some(name) = self.boxed_builtin_callable(expression) {
            return Err(self.scoped_builtin_error(name, expression));
        }
        if self.unshadowed_len(expression) {
            return Ok(self.builtin_len());
        }
        let binding = self.resolve(expression);
        if let Some(done) = self.non_call_binding(expression, base_binding, binding)? {
            return Ok(done);
        }
        self.non_call_value(expression, base_binding, binding)
    }

    /// The binding-driven cases of [`Self::non_call_expr`]; `None` when none applies.
    fn non_call_binding(
        &mut self,
        expression: &ast::Expr,
        base_binding: Option<Binding>,
        binding: Option<Binding>,
    ) -> Result<Option<Expr>, String> {
        if binding == Some(Binding::Intrinsic(Intrinsic::AttrGetter)) {
            return Err(self.runtime_attrgetter(expression));
        }
        if binding == Some(Binding::Intrinsic(Intrinsic::PopenActive)) {
            return Ok(Some(Expr {
                ty: self.types.list(Type::ActivePopen),
                kind: ExprKind::Builtin(
                    Builtin::process(ir::ProcessOperation::PopenActive),
                    Vec::new(),
                ),
            }));
        }
        if typing::is_dummy(self.graph, binding) {
            return Ok(Some(typing::dummy()));
        }

        if let Some(name) = Self::collection_class_name(binding)
            && !self.local_collection_root(expression)
        {
            return Ok(Some(annotations::class_value(name)));
        }
        self.check_module_member(expression, binding, |_| base_binding)?;
        if let ast::Expr::Attribute(attr) = expression
            && let Some(Binding::Intrinsic(Intrinsic::AnnotationFormat(number))) = base_binding
        {
            match attr.attr.as_str() {
                "value" => return Ok(Some(Expr::integer(number))),
                "name" => {
                    return Ok(Some(unpacking::string(
                        ["VALUE", "VALUE_WITH_FAKE_GLOBALS", "FORWARDREF", "STRING"]
                            [(number - 1) as usize],
                    )));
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
            return Ok(Some(Expr {
                ty: Type::ProcessSelectorClass,
                kind: ExprKind::Builtin(
                    Builtin::process(ir::ProcessOperation::SelectorClass(mode)),
                    Vec::new(),
                ),
            }));
        }
        if let Some(Binding::Intrinsic(
            Intrinsic::Declaration(symbol) | Intrinsic::RuntimeImport(symbol),
        )) = binding
        {
            return Err(error(
                self.source,
                expression,
                &format!("no native implementation for {symbol}"),
            ));
        }
        if let ast::Expr::Attribute(attr) = expression
            && let Some(value) = self.calendar_class_attribute(attr, base_binding)?
        {
            return Ok(Some(value));
        }
        if let Some(target) = binding {
            // Calls to the sealed compile intrinsic have their own checked operands.
            // Taking the callable, flag object, or module itself requires its live namespace.
            if matches!(
                target,
                Binding::IntrinsicModule(crate::modules::IntrinsicModule::Re)
                    | Binding::Intrinsic(Intrinsic::RegexCompile | Intrinsic::RegexMultiline)
            ) {
                return Err(self.scoped_builtin_error("the re module binding", expression));
            }
            if target == Binding::Intrinsic(Intrinsic::CalendarUtc) {
                return Ok(Some(calendar::utc()));
            }
            if matches!(target, Binding::Module(_) | Binding::IntrinsicModule(_))
                && let Some(module) = self.module_docs(target, expression)?
            {
                return Ok(Some(module));
            }
            if let Binding::Module(id) = target {
                if self.graph.modules[id].is_namespace() {
                    return Err(self.object_runtime_export("a namespace package value", expression));
                }
                return Ok(Some(Expr {
                    ty: Type::SourceModule,
                    kind: ExprKind::Builtin(
                        Builtin::SourceModule,
                        vec![
                            unpacking::string(&self.graph.modules[id].name),
                            unpacking::string(self.graph.module_filename(id).to_string_lossy()),
                        ],
                    ),
                }));
            }
            if let Some(value) = self.errno_value(target, expression) {
                return Ok(Some(value));
            }
        }
        if let Some(Binding::Intrinsic(Intrinsic::SocketConstant(name))) = binding {
            return Ok(Some(socket::constant(name)));
        }
        if let Some(Binding::Intrinsic(
            Intrinsic::LogLevel(level)
            | Intrinsic::IntConstant(level)
            | Intrinsic::AnnotationFormat(level),
        )) = binding
        {
            return Ok(Some(Expr::integer(level)));
        }
        if let Some(field) = expression.as_attribute_expr()
            && let Some(prefix) = cache_paths::config(field, binding, || base_binding)
        {
            return Ok(Some(cache_paths::op(
                ir::CachePathOperation::Get(prefix),
                self.types.optional(Type::Str),
                vec![],
            )));
        }
        self.reject_class_receiver_value(expression)?;
        if let Some(name) = expression.as_name_expr()
            && let Some(binding) = self.local_functions.get(name.id.as_str())
        {
            if let Some(slot) = binding.value_slot {
                return Ok(Some(self.local(slot)));
            }
            if binding.is_bound() {
                if let Some(reason) = binding.closure_refusal() {
                    return Err(reason.to_owned().into());
                }
                // A value read needs the callable created by this execution of def,
                // including its particular closure and its Python identity.
                let failure = self.scoped_builtin_error("a local function value", expression);
                if self.missing_operation(&failure) {
                    return Ok(Some(Expr::unrepresented()));
                }
                return Err(failure);
            }
            return Err(error(
                self.source,
                expression,
                "local functions require a direct call or a noncapturing map/filter callback",
            ));
        }
        if let Some(Binding::Definition(definition)) = binding
            && let Some(signature) = self.functions.get(&definition)
        {
            // A registered definition lives in its Python namespace. Its value can be
            // stored in a container without inventing a fixed callable signature.
            if signature.registered_frame() {
                if let ast::Expr::Name(name) = expression {
                    self.globals
                        .missing_bindings
                        .borrow_mut()
                        .remove(&signature.id);
                    return Ok(Some(registered::values::name_binding(name.id.clone())));
                }
                return Err(self.classified_error(
                    Kind::ScopedObject,
                    expression,
                    "function lookup requires its Python namespace",
                ));
            }
            return self
                .callable_value(signature, None, None, expression)
                .map(Some);
        }
        if let Some(Binding::Intrinsic(
            op @ (Intrinsic::Copy(_) | Intrinsic::RmTree | Intrinsic::Move | Intrinsic::DestInSrc),
        )) = binding
        {
            return self.shutil_function_value(op, None, expression).map(Some);
        }
        match binding {
            Some(Binding::Value(mut definition)) => {
                let module = &self.graph.modules[definition.module];
                if definition.module == self.module
                    && let ast::Expr::Name(name) = expression
                    && module.implicit_value_name(0) == Some(name.id.as_str())
                {
                    // A deferred load sees the namespace at invocation. An eager load before
                    // the first explicit assignment still sees the value installed on entry.
                    if self
                        .graph
                        .session
                        .operand_types(self.module)
                        .reads_deferred_global(expression)
                    {
                        self.require_registered_operation(expression)?;
                        return Ok(Some(registered::values::name_binding(name.id.clone())));
                    }
                    if definition.statement != 0
                        && self.globals.slot(definition, 0).is_none()
                        && self
                            .graph
                            .session
                            .is_unbound_module_read(self.module, expression)
                    {
                        definition.statement = 0;
                    }
                }
                let mut value = self.read_module_value(definition, None, expression)?;
                if let ast::Expr::Name(name) = expression
                    && let Some((slot, payload)) = self.settled_cell(&name.id)
                    && self
                        .cell_keys
                        .get(&slot)
                        .is_some_and(|key| self.narrowed.get(key) == Some(&payload))
                {
                    value = Expr {
                        ty: payload,
                        kind: ExprKind::Unwrap(Box::new(value)),
                    };
                }
                if let Some(sites) = &mut self.fixed_sites
                    && definition.module == self.module
                    && let ast::Expr::Name(name) = expression
                    && (self.class.is_none()
                        || !ruff_python_stdlib::identifiers::is_mangled_private(&name.id))
                {
                    sites.module_read(name, &value);
                }
                return Ok(Some(value));
            }
            Some(Binding::ImportedValue(definition, member)) => {
                return self
                    .read_module_value(definition, Some(member), expression)
                    .map(Some);
            }
            _ => {}
        }
        if let ast::Expr::Attribute(attr) = expression
            && attr.attr.as_str() == "avoids_symlink_attacks"
            && base_binding == Some(Binding::Intrinsic(Intrinsic::RmTree))
        {
            return Ok(Some(Expr::boolean(true)));
        }
        if let Some(Binding::Intrinsic(Intrinsic::AccessMode(mode))) = binding {
            return Ok(Some(Expr::integer(mode)));
        }
        if let Some(Binding::Intrinsic(symbol @ (Intrinsic::Argv | Intrinsic::OrigArgv))) = binding
        {
            return Ok(Some(Expr {
                ty: self.types.list(Type::Str),
                kind: ExprKind::Builtin(
                    if symbol == Intrinsic::Argv {
                        Builtin::SysArgv
                    } else {
                        Builtin::SysOrigArgv
                    },
                    Vec::new(),
                ),
            }));
        }
        // A module exported by a source module is read from the owner's live namespace.
        let module_member = self.graph.modules[self.module].is_program_source()
            && matches!(
                (base_binding, binding),
                (Some(Binding::Module(_)), Some(Binding::IntrinsicModule(_)))
            );
        if (module_member || binding == Some(Binding::Intrinsic(Intrinsic::DefaultDict)))
            && self.has_static_namespace_root(expression)
        {
            let source = self
                .registered
                .unwrap_or_else(|| {
                    self.graph.modules[self.module].registered_values(&self.graph.session)
                })
                .operands(self.source, self.graph.python_optimization());
            if let Some(value) = registered::values::registered_value(expression, source) {
                self.require_registered_operation(expression)?;
                return Ok(Some(value));
            }
        }
        // The declaration prefix has installed this Python class before the checked FILE tail.
        if matches!(binding, Some(Binding::RegisteredClass(_)))
            && self.placement_only
            && self.module_scope
            && self.fixed_sites.is_some()
            && self.namespace.is_none()
            && let Some(name) = expression.as_name_expr()
        {
            return Ok(Some(self.expression_at(
                name.range(),
                registered::values::name_binding(name.id.clone()),
            )));
        }
        if binding.is_some_and(Binding::is_registered_object) {
            self.require_registered_operation(expression)?;
            return Ok(Some(Expr::unrepresented()));
        }
        if binding == Some(Binding::RuntimeClass) {
            return Err(self.object_export_error("a class defined in a module guard", expression));
        }
        if binding == Some(Binding::ConditionalValue) {
            let operation = "a value selected by a module guard";
            let module = &self.graph.modules[self.module];
            if let Some(name) = expression.as_name_expr()
                && module
                    .optional_imports
                    .values()
                    .flatten()
                    .any(|alias| alias == name.id.as_str())
            {
                if module.is_program_source() && self.has_static_namespace_root(expression) {
                    // The try binds the alias on either arm. Read it after intervening imports.
                    self.require_registered_representation(|| {
                        self.scoped_builtin_error(operation, name)
                    })?;
                    return Ok(Some(registered::values::located_name(name)));
                }
                return Err(self.object_export_error(operation, expression));
            }
            return Err(self.object_runtime_export(operation, expression));
        }
        if let Some(Binding::Intrinsic(symbol)) = binding {
            if let Some((flags, executable)) = &self.graph.command_startup {
                match symbol {
                    Intrinsic::SysExecutable => {
                        return Ok(Some(unpacking::string(executable.clone())));
                    }
                    Intrinsic::SysDontWriteBytecode => {
                        return Ok(Some(Expr::boolean(flags.dont_write_bytecode)));
                    }
                    _ => {}
                }
            }
            match symbol {
                Intrinsic::GetEnv if cfg!(unix) && self.graph.command_startup.is_some() => {
                    return Err(self.scoped_builtin_error("os.getenv", expression));
                }
                Intrinsic::UrlSplit => {
                    return Err(self.scoped_builtin_error("urllib.parse.urlsplit", expression));
                }
                Intrinsic::CodecGetWriter => {
                    return Err(self.object_builtin_error("codecs.getwriter", expression));
                }
                Intrinsic::Popen | Intrinsic::CompletedProcess if cfg!(unix) => {
                    return Err(self.scoped_builtin_error("subprocess process class", expression));
                }
                Intrinsic::SplitResult { .. } => {
                    return Err(self.scoped_builtin_error("urllib.parse result class", expression));
                }
                Intrinsic::Chdir => {
                    return Err(self.scoped_builtin_error("posix.chdir", expression));
                }
                Intrinsic::TracebackFormatter(name) | Intrinsic::ObjectOnlyExport(name) => {
                    return Err(self.object_export_error(name, expression));
                }
                // Calls and specialized class attributes have already been handled.
                // A first-class datetime type needs its actual Python object.
                Intrinsic::Calendar(_) | Intrinsic::ClockTime
                    if ast::name::UnqualifiedName::from_expr(expression)
                        .is_some_and(|name| !self.names.contains_key(name.segments()[0])) =>
                {
                    return Err(self.scoped_builtin_error("datetime class value", expression));
                }
                Intrinsic::Callable => {
                    return Err(self.scoped_builtin_error("the Callable object", expression));
                }
                Intrinsic::NamedHash(
                    "blake2b" | "blake2s" | "sha3_224" | "sha3_256" | "sha3_384" | "sha3_512"
                    | "shake_128" | "shake_256",
                ) => {
                    self.graph.needs_object_runtime.set(true);
                    return Err(self.classified_error(
                        Kind::Object,
                        expression,
                        "a hash constructor used as a type requires native object dispatch",
                    ));
                }
                Intrinsic::CachedProperty => {
                    return Err(self.object_runtime_export("functools.cached_property", expression));
                }
                Intrinsic::Base64Decode => {
                    return Err(self.scoped_builtin_error("base64.b64decode", expression));
                }
                Intrinsic::MathPerm => {
                    return Err(error(
                        self.source,
                        expression,
                        "checked math.perm requires a direct call",
                    ));
                }
                Intrinsic::ScopedObjectExport("math.sumprod") => {
                    return Err(error(
                        self.source,
                        expression,
                        "checked math.sumprod requires a direct call",
                    ));
                }
                Intrinsic::ScopedObjectExport("operator.is_" | "operator.is_not") => {
                    return Err(error(
                        self.source,
                        expression,
                        "checked operator identity functions require a direct call",
                    ));
                }
                Intrinsic::ScopedObjectExport(name) => {
                    return Err(self.scoped_builtin_error(name, expression));
                }
                Intrinsic::Fd(ir::FdOperation::TcGetPgrp) => {
                    return Err(self.object_runtime_export("posix.tcgetpgrp", expression));
                }
                Intrinsic::Fd(ir::FdOperation::TcSetPgrp) => {
                    return Err(self.object_runtime_export("posix.tcsetpgrp", expression));
                }
                Intrinsic::ObjectRuntimeExport(name) => {
                    return Err(self.object_runtime_export(name, expression));
                }
                Intrinsic::RegisteredImport(name) => {
                    return Err(self.object_runtime_export(name, expression));
                }
                Intrinsic::Fnmatch(ir::FnmatchOperation::Match { normcase }) => {
                    return Ok(Some(fnmatch::function(self.types, normcase)));
                }
                Intrinsic::OperatorCall => {
                    return Err(error(
                        self.source,
                        expression,
                        "checked operator.call requires a direct call",
                    ));
                }
                Intrinsic::OperatorNot => {
                    return Err(error(
                        self.source,
                        expression,
                        "checked operator.not_ requires a direct call",
                    ));
                }
                Intrinsic::BuiltinsHex => {
                    return Err(self.scoped_builtin_error("builtins.hex", expression));
                }
                Intrinsic::BuiltinsLen => return Ok(Some(self.builtin_len())),
                Intrinsic::CodecBom(bytes) => {
                    return Ok(Some(Expr {
                        ty: Type::Bytes,
                        kind: ExprKind::Bytes(bytes.to_vec()),
                    }));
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
                    return Ok(Some(Expr {
                        ty: Type::Bytes,
                        kind: ExprKind::Conditional(Box::new(test), bytes(little), bytes(big)),
                    }));
                }
                // Specialized lookups and mutations are handled at their call sites.
                // When the mapping itself escapes, preserve its identity and live views.
                Intrinsic::Environ | Intrinsic::EnvironBytes => {
                    return Err(self.scoped_builtin_error("environment mapping", expression));
                }
                Intrinsic::Stdin => return Err(self.object_runtime_export("sys.stdin", expression)),
                Intrinsic::Stdout => return Ok(Some(self.stdout_value())),
                Intrinsic::OriginalStdout | Intrinsic::Stderr => {
                    return Ok(Some(Expr {
                        ty: Type::TextIO,
                        kind: ExprKind::Builtin(
                            Builtin::SysOriginalOutput {
                                stderr: symbol == Intrinsic::Stderr,
                            },
                            vec![],
                        ),
                    }));
                }
                Intrinsic::BuiltinsLast => {
                    return Ok(Some(Expr {
                        ty: Type::ObjectValue,
                        kind: ExprKind::Builtin(Builtin::BuiltinsLast, vec![]),
                    }));
                }
                Intrinsic::JsonLoads => {
                    return self.json_load_callable(None, None, expression).map(Some);
                }
                Intrinsic::DescriptorConstant(name) => {
                    return Ok(Some(Expr {
                        ty: Type::Int,
                        kind: ExprKind::Builtin(
                            Builtin::process(ir::ProcessOperation::DescriptorConstant(name)),
                            vec![],
                        ),
                    }));
                }
                Intrinsic::HashAlgorithms { guaranteed } => {
                    return Ok(Some(Expr {
                        ty: self.types.set(Type::Str),
                        kind: ExprKind::Builtin(Builtin::HashAlgorithms { guaranteed }, vec![]),
                    }));
                }
                Intrinsic::Linecache(ir::LinecacheOperation::Cache) => {
                    return Ok(Some(self.linecache_mapping()));
                }
                Intrinsic::InspectSentinel => return Ok(Some(inspect::sentinel())),
                Intrinsic::Placeholder(kind) => return Ok(Some(partials::singleton(kind))),
                Intrinsic::WrapperAttributes(fields) => {
                    return Ok(Some(functools::wrapper_attributes(fields, self.types)));
                }
                Intrinsic::OsPathsep { posix: true } => return Ok(Some(unpacking::string(":"))),
                Intrinsic::OsSeparator { alternate, posix } => {
                    if posix {
                        return Ok(Some(if alternate {
                            Expr::none()
                        } else {
                            unpacking::string("/")
                        }));
                    }
                    return Ok(Some(Expr {
                        ty: if alternate {
                            self.types.optional(Type::Str)
                        } else {
                            Type::Str
                        },
                        kind: ExprKind::Builtin(Builtin::OsSeparator { alternate }, vec![]),
                    }));
                }
                config @ (Intrinsic::StartupFilesystemRoots | Intrinsic::ModuleSuffixes) => {
                    let values: Vec<Expr> = if config == Intrinsic::ModuleSuffixes {
                        imre_ast::module_suffixes()
                            .into_iter()
                            .map(unpacking::string)
                            .collect()
                    } else {
                        self.graph
                            .filesystem_roots
                            .iter()
                            .map(|root| {
                                let path = root.to_str().ok_or_else(|| {
                                    error(self.source, expression, "filesystem roots must be valid UTF-8 for checked discovery")
                                })?;
                                Ok(unpacking::string(path))
                            })
                            .collect::<Result<_, String>>()?
                    };
                    let tuple = Expr {
                        ty: self.types.tuple(vec![Type::Str; values.len()]),
                        kind: ExprKind::Tuple(values),
                    };
                    return self
                        .coerce(tuple, self.types.var_tuple(Type::Str), expression)
                        .map(Some);
                }
                Intrinsic::StringConstant(value) => return Ok(Some(unpacking::string(value))),
                Intrinsic::BoolConstant(value) => return Ok(Some(Expr::boolean(value))),
                Intrinsic::LogRecordFlag(mask) => {
                    return Ok(Some(logging_records::op(
                        ir::LogRecordOperation::Flag,
                        Type::Bool,
                        vec![Expr::integer(mask)],
                    )));
                }
                Intrinsic::LogRoot => return Ok(Some(self.root_logger())),
                Intrinsic::LevelMap { names } => return Ok(Some(self.logging_level_map(names))),
                Intrinsic::SysBuiltinModuleNames if self.has_static_namespace_root(expression) => {
                    return Ok(Some(Expr {
                        ty: self.types.var_tuple(Type::Str),
                        kind: ExprKind::Builtin(Builtin::SysBuiltinModuleNames, vec![]),
                    }));
                }
                Intrinsic::SysStdlibModuleNames => {
                    return Ok(Some(Expr {
                        ty: Type::FrozenStrings,
                        kind: ExprKind::Builtin(Builtin::SysStdlibModuleNames, vec![]),
                    }));
                }
                Intrinsic::SysImplementation => {
                    return Ok(Some(Expr {
                        ty: Type::SysImplementation,
                        kind: ExprKind::Builtin(Builtin::SysImplementation, vec![]),
                    }));
                }
                Intrinsic::SysMaxSize => {
                    return Ok(Some(Expr {
                        ty: Type::Int,
                        kind: ExprKind::Builtin(Builtin::SysMaxSize, Vec::new()),
                    }));
                }
                Intrinsic::SysVersionInfo => return Ok(Some(self.sys_version_info(false))),
                Intrinsic::SysThreadInfo => return Ok(Some(self.sys_thread_info())),
                Intrinsic::SysHexversion => {
                    return Ok(Some(Expr::integer(crate::version::hex(
                        crate::version::components(false),
                    ))));
                }
                Intrinsic::SysVersion => {
                    let [major, minor, micro] = crate::version::components(false);
                    return Ok(Some(unpacking::string(format!(
                        "{major}.{minor}.{micro} (Imre {})",
                        env!("CARGO_PKG_VERSION")
                    ))));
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
                    return Ok(Some(Expr {
                        ty: Type::Str,
                        kind: ExprKind::Builtin(operation, Vec::new()),
                    }));
                }
                _ => {}
            }
        }
        Ok(None)
    }

    /// The syntax-driven cases of [`Self::non_call_expr`].
    fn non_call_value(
        &mut self,
        expression: &ast::Expr,
        base_binding: Option<Binding>,
        binding: Option<Binding>,
    ) -> Result<Expr, String> {
        if let Some(literal) = literals::unsigned_scalar(expression, self.source)? {
            return Ok(self.expression_at(expression.range(), literal));
        }
        let (ty, kind) = match expression {
            ast::Expr::NumberLiteral(_) if self.graph.command_startup.is_some() => {
                return Err(self.scoped_builtin_error("complex literal", expression));
            }
            ast::Expr::NumberLiteral(_) => {
                return Err(error(
                    self.source,
                    expression,
                    "complex numeric literals are unsupported",
                ));
            }
            ast::Expr::FString(value) => return self.fstring(value),
            ast::Expr::TString(_) => {
                return Err(self.object_builtin_error("template literal", expression));
            }
            ast::Expr::Lambda(lambda) => return self.lambda_value(lambda, None, None),
            ast::Expr::Named(value) => return self.named_expression(value, None),
            ast::Expr::If(value) => return self.conditional(value, None, None),
            ast::Expr::Name(name)
                if let Some(value) = debug_operand(name, self.graph.python_optimization()) =>
            {
                (Type::Bool, value)
            }
            ast::Expr::Name(name)
                if name.id == "__file__"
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
            ast::Expr::Name(name) if name.id == "__file__" => (
                Type::Str,
                ExprKind::Str(
                    self.graph
                        .module_filename(self.module)
                        .to_string_lossy()
                        .into_owned(),
                ),
            ),
            ast::Expr::Name(name)
                if name.id == "__package__"
                    && !self.names.contains_key("__package__")
                    && binding.is_none() =>
            {
                match self.graph.module_package(self.module) {
                    Some(package) => (Type::Str, ExprKind::Str(package.to_owned())),
                    None => (Type::None, ExprKind::None),
                }
            }
            ast::Expr::Name(name)
                if name.id == "__name__" && !self.names.contains_key("__name__") =>
            {
                let name = if self.module == self.graph.entry {
                    "__main__"
                } else {
                    &self.graph.modules[self.module].name
                };
                (Type::Str, ExprKind::Str(name.to_owned()))
            }
            ast::Expr::Name(name) => {
                let Some(&slot) = self.names.get(name.id.as_str()) else {
                    let name = name.id.as_str();
                    if binding.is_none() {
                        let operands = self.graph.session.operand_types(self.module);
                        if operands.reads_deferred_global(expression)
                            || (self.module_scope
                                && operands.reads_nested_module_binding(expression))
                        {
                            self.require_registered_operation(expression)?;
                            return Ok(registered::values::name_binding(name));
                        }
                        if name == "__doc__" {
                            return Ok(Expr::none());
                        }
                        if let Some(value) = annotations::builtin_type(name) {
                            return Ok(value);
                        }
                    }
                    if self.comprehension_targets.contains(name) {
                        return Err(error(
                            self.source,
                            expression,
                            "comprehension local may be uninitialized on this path",
                        ));
                    }
                    if (imre_ast::providers::BUILTIN_FUNCTIONS.contains(&name)
                        || imre_ast::exceptions::boxed_builtin_kind(name).is_some())
                        && binding.is_none()
                        && self.local_function_binding(expression).is_none()
                    {
                        self.require_builtin_scope(name, expression);
                        return Ok(registered::values::name_binding(name));
                    }
                    if matches!(
                        binding,
                        Some(Binding::IntrinsicModule(
                            crate::modules::IntrinsicModule::Builtins
                        ))
                    ) {
                        return Err(
                            self.scoped_builtin_error("the builtin module as a value", expression)
                        );
                    }
                    if self.graph.modules[self.module].is_program_source()
                        && matches!(binding, Some(Binding::IntrinsicModule(_)))
                    {
                        self.require_registered_operation(expression)?;
                        return Ok(registered::values::name_binding(name));
                    }
                    if let Some(Binding::Definition(_) | Binding::TypeAlias(..)) = binding {
                        return Err(self.classified_error(
                            Kind::ScopedObject,
                            expression,
                            "using this definition as a value requires object dispatch",
                        ));
                    }
                    return Err(error(
                        self.source,
                        expression,
                        "name is not a local value; globals and first-class functions are unsupported",
                    ));
                };
                return self.read_name_slot(expression, name.id.as_str(), slot);
            }
            ast::Expr::List(list) => {
                if list
                    .elts
                    .iter()
                    .any(|value| matches!(value, ast::Expr::Starred(_)))
                {
                    return self.expanded_sequence(&list.elts, None, false, list);
                }
                let mut values = Vec::new();
                let mut element = Type::Int;
                let mut mixed = false;
                for value in &list.elts {
                    let item = Self::inferred_stream(self.expr(value)?);
                    if values.is_empty() {
                        element = item.ty;
                    }
                    if self.can_mix_list_items(element, item.ty) {
                        mixed |= item.ty != element;
                    } else if element != item.ty && element != Type::PythonObject {
                        // Retain mixed element evidence when the list is later consumed
                        // through a binding, just as for an inferred append.
                        self.require_registered_operation(list)?;
                        element = Type::ObjectValue;
                        mixed = false;
                    }
                    values.push(item);
                }
                if mixed {
                    // Local storage can infer this closed layout. Module globals and
                    // lists with a declared element type retain their storage contract.
                    element = self.types.string_or_int();
                    values = values
                        .into_iter()
                        .zip(&list.elts)
                        .map(|(item, at)| self.coerce(item, element, at))
                        .collect::<StdResult<_, _>>()?;
                }
                (self.types.list(element), ExprKind::List(values))
            }
            ast::Expr::Dict(dict) => {
                if dict
                    .items
                    .iter()
                    .any(|item| item.key.is_none() && self.probe_document(&item.value))
                {
                    return Ok(self.document_literal(expression, documents::MAP)?.unwrap());
                }
                return self.dictionary(dict, None, None);
            }
            ast::Expr::Set(set) => return self.set_literal(set, None, None),
            ast::Expr::Tuple(tuple) => {
                if tuple
                    .elts
                    .iter()
                    .any(|v| matches!(v, ast::Expr::Starred(_)))
                {
                    return self.expanded_tuple(tuple, None);
                }
                let values = tuple
                    .elts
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
                        .map(|v| self.document_coerce(v, documents::ANY, tuple))
                        .collect::<StdResult<Vec<_>, _>>()?
                } else {
                    values
                };
                let ty = self
                    .types
                    .tuple(values.iter().map(|value| value.ty).collect());
                (ty, ExprKind::Tuple(values))
            }
            ast::Expr::UnaryOp(unary) => {
                if let Some(literal) = literals::signed_number(expression, |ty| ty == Type::Float) {
                    return Ok(self.expression_at(expression.range(), literal));
                }
                let value = if unary.op == ast::UnaryOp::Not {
                    self.condition_at(&unary.operand, None)?
                } else {
                    self.expr(&unary.operand)?
                };
                if let Some(result) = self.special_unary(unary.op, &value, expression)? {
                    return Ok(result);
                }
                let value = match unary.op {
                    ast::UnaryOp::Not => value,
                    _ => Self::enum_integer(value),
                };
                let ty = match unary.op {
                    ast::UnaryOp::Not => Type::Bool,
                    ast::UnaryOp::Invert => {
                        self.expect(Type::Int, value.ty, expression)?;
                        Type::Int
                    }
                    ast::UnaryOp::USub | ast::UnaryOp::UAdd => {
                        if value.ty == Type::Calendar(ir::CalendarType::Delta)
                            && unary.op == ast::UnaryOp::USub
                        {
                            return Ok(calendar::op(ir::CalendarOp::Negate, value.ty, vec![value]));
                        }
                        if self.types.is_counter(value.ty) {
                            let op = if unary.op == ast::UnaryOp::UAdd {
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
                                expression,
                                "unary signs require int or float",
                            ));
                        }
                        value.ty
                    }
                };
                return Ok(self.expression_at(expression.range(), Expr::unary(unary.op, value, ty)));
            }
            ast::Expr::BoolOp(boolean) => {
                return self.boolean_value(boolean, None);
            }
            ast::Expr::Compare(compare) => {
                let value = self.compare_value(expression, compare)?;
                (value.ty, value.kind)
            }
            ast::Expr::Subscript(subscript) => {
                let value = self.subscript_value(expression, subscript)?;
                (value.ty, value.kind)
            }
            ast::Expr::Await(awaited) => {
                if !self.asynchronous {
                    return Err(error(
                        self.source,
                        awaited,
                        "await outside an async function",
                    ));
                }
                if let ast::Expr::Call(call) = &*awaited.value
                    && self.resolve(&call.func) == Some(Binding::Intrinsic(Intrinsic::Gather))
                {
                    return self.async_gather(call);
                }
                if let ast::Expr::Call(call) = &*awaited.value
                    && let Some(process) = self.async_process_await(call)?
                {
                    return Ok(process);
                }
                let value = self.expr(&awaited.value)?;
                return self.task_await(value, false, awaited);
            }
            ast::Expr::Attribute(attribute) => {
                let value = self.attribute_value(attribute, base_binding, binding)?;
                (value.ty, value.kind)
            }
            ast::Expr::Call(_) | ast::Expr::BinOp(_) => unreachable!("dispatched by typed_expr"),
            ast::Expr::Generator(_) => {
                return Err(error(
                    self.source,
                    expression,
                    "generator expressions require an immediate for, comprehension, list, sum, min, max, any, or all consumer",
                ));
            }
            ast::Expr::Yield(_) | ast::Expr::YieldFrom(_) => {
                return Err(error(
                    self.source,
                    expression,
                    "generator suspension requires a registered frame",
                )
                .classify(Kind::FrameSuspension));
            }
            _ => {
                return Err(error(
                    self.source,
                    expression,
                    "unsupported expression in the Imre subset",
                ));
            }
        };
        let kind = match kind {
            ExprKind::Builtin(Builtin::RaiseException, mut operands) => {
                let exception = operands
                    .pop()
                    .expect("a failing expression carries an exception");
                operands.push(self.exception_origin(exception, expression));
                ExprKind::Builtin(Builtin::RaiseException, operands)
            }
            kind => kind,
        };
        Ok(Expr { ty, kind })
    }

    /// The `Compare` case of [`Self::non_call_value`], in its own frame.
    fn compare_value(
        &mut self,
        expression: &ast::Expr,
        compare: &ast::ExprCompare,
    ) -> Result<Expr, String> {
        if let Some((left, op, right)) = self.identity_test(expression) {
            return self.identity_comparison(left, right, op, expression);
        }
        if !self.float_sum_comparison && Self::compares_a_sum(compare) {
            return self.float_sum_comparison(expression, compare);
        }
        if compare.ops.len() == 1 && matches!(compare.ops[0], ast::CmpOp::In | ast::CmpOp::NotIn) {
            let key = self.expr(&compare.operands[0])?;
            let receiver = Self::string_value(self.expr(&compare.operands[1])?);
            if receiver.ty == Type::Context && !matches!(key.ty, Type::ContextVar(_)) {
                return self.context_key_error(receiver, key, None, true, Type::Bool, expression);
            }
            if receiver.ty == Type::Context && matches!(key.ty, Type::ContextVar(_)) {
                let found = contextvars::op(
                    ir::ContextOperation::ContextContains,
                    Type::Bool,
                    vec![key, receiver],
                );
                return Ok(if compare.ops[0] == ast::CmpOp::NotIn {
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
            if let Some(found) = self.special_membership(&key, &receiver, expression)? {
                return Ok(if compare.ops[0] == ast::CmpOp::NotIn {
                    Expr::not(found)
                } else {
                    found
                });
            }
            if self.mapping_class(receiver.ty).is_some() {
                let found = self.mapping_membership(key, receiver, expression)?;
                return Ok(if compare.ops[0] == ast::CmpOp::NotIn {
                    Expr::not(found)
                } else {
                    found
                });
            }
            // A bytearray answers as the bytes it holds at the test.
            let (key, receiver) = if receiver.ty == Type::ByteArray {
                (Self::held_bytes(key), Self::held_bytes(receiver))
            } else if receiver.ty == Type::Bytes {
                (Self::held_bytes(key), receiver)
            } else {
                (key, receiver)
            };
            if receiver.ty == Type::Bytes {
                return self.bytes_membership(key, receiver, compare.ops[0], expression);
            }
            if let Some(fields) = self.types.fields(receiver.ty) {
                let scalar = match key.ty {
                    Type::StrLiteral(_) => Type::Str,
                    ty => ty,
                };
                if !fields.is_empty()
                    && (!matches!(scalar, Type::Str | Type::Int | Type::Bool | Type::Bytes)
                        || fields.iter().any(|&field| field != scalar))
                {
                    self.require_registered_operation(compare)?;
                }
                let value = registered::values::comparison(compare, vec![key, receiver], None);
                return Ok(self.expression_at(compare.range(), value));
            }
            if self.types.var_tuple_element(receiver.ty) == Some(Type::Str)
                && matches!(key.ty, Type::Int | Type::None | Type::Bool | Type::Float)
            {
                let result = Expr::boolean(compare.ops[0] == ast::CmpOp::NotIn);
                let result = self.evaluated_receiver(Some(receiver), result);
                return Ok(self.evaluated_receiver(Some(key), result));
            }
            let receiver = if receiver.ty == Type::ModuleNamespace {
                errno::op(ir::ErrnoOperation::Keys, Type::StringKeys, vec![receiver])
            } else {
                receiver
            };
            let (key_type, builtin) = if let Some((target_key, _)) = self.types.mapping(receiver.ty)
            {
                if target_key == Type::Int && key.ty == Type::ObjectValue {
                    (key.ty, Builtin::Errno(ir::ErrnoOperation::MemberContains))
                } else if matches!(target_key, Type::IntEnum(_)) && key.ty == Type::Int {
                    (Type::Int, Builtin::DictContains)
                } else {
                    (target_key, Builtin::DictContains)
                }
            } else if receiver.ty == Type::ReadOnlyObjectMapping {
                (Type::Str, Builtin::DictContains)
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
            } else if self.placement_only
                && self.types.element(receiver.ty).is_some_and(|element| {
                    key.ty == Type::PythonObject || element == Type::PythonObject
                })
            {
                return Ok(registered::values::comparison(
                    compare,
                    vec![key, receiver],
                    None,
                ));
            } else if receiver.ty == Type::PythonObject
                || (key.ty == Type::Float && self.types.element(receiver.ty) == Some(Type::Float))
            {
                return Err(self.scoped_builtin_error("membership", expression));
            } else {
                return Err(error(
                    self.source,
                    expression,
                    "membership requires a concrete dictionary or set",
                ));
            };
            let key = if receiver.ty == Type::ListInt {
                self.coerce(key, key_type, expression)?
            } else if key_type == Type::Str {
                Self::string_value(key)
            } else {
                key
            };
            // None equals no element of a container that never holds None, so a
            // nullable needle tests its payload. `None in text` raises instead.
            let mut operands = calls::ArgumentScope::default();
            let (key, receiver, absent) = if self.types.payload(key.ty) == Some(key_type)
                && !matches!(builtin, Builtin::StringContains)
            {
                let mut place = |checker: &mut Self, value: Expr| {
                    if Self::stored_place(&value) {
                        value
                    } else {
                        operands.hold(checker, value)
                    }
                };
                let (key, receiver) = (place(self, key), place(self, receiver));
                let absent = Expr {
                    ty: Type::Bool,
                    kind: ExprKind::Builtin(Builtin::IsNone, vec![key.clone()]),
                };
                let key = Expr {
                    ty: key_type,
                    kind: ExprKind::Unwrap(Box::new(key)),
                };
                (key, receiver, Some(absent))
            } else {
                (key, receiver, None)
            };
            self.expect(key_type, key.ty, expression)?;
            let mut result = Expr {
                ty: Type::Bool,
                kind: ExprKind::Builtin(builtin, vec![key, receiver]),
            };
            if let Some(absent) = absent {
                result = operands.finish(Expr {
                    ty: Type::Bool,
                    kind: ExprKind::Conditional(
                        Box::new(absent),
                        Box::new(Expr::boolean(false)),
                        Box::new(result),
                    ),
                });
            }
            if compare.ops[0] == ast::CmpOp::NotIn {
                result = Expr::not(result);
            }
            return Ok(result);
        }
        let mut values = Vec::new();
        let mut exit = None;
        // `type(x) == C` and `x.__class__ is C`: the class name is a class value.
        let class_test = matches!(
            compare.ops.as_ref(),
            [ast::CmpOp::Is | ast::CmpOp::IsNot | ast::CmpOp::Eq | ast::CmpOp::NotEq]
        );
        for (index, value) in compare.operands.iter().enumerate() {
            let named = class_test
                && self.class_of_instance(&compare.operands[1 - index])
                && self.class_reference(value).is_some();
            values.push(if named {
                self.expr_expected(value, Type::BuiltinClass)?
            } else {
                self.expr(value)?
            });
            if compare.ops.len() > 1 && index != 0 {
                self.merge_exit(&mut exit);
            }
        }
        if let Some(exit) = exit {
            self.restore_state(exit);
        }
        if values.iter().any(|value| value.ty == Type::ByteArray)
            && !compare
                .ops
                .iter()
                .any(|op| matches!(op, ast::CmpOp::Is | ast::CmpOp::IsNot))
        {
            if values
                .iter()
                .all(|value| matches!(value.ty, Type::Bytes | Type::ByteArray))
            {
                // Bytes and bytearrays compare by the bytes they hold.
                values = values.into_iter().map(Self::held_bytes).collect();
            } else if values
                .iter()
                .all(|value| value.ty == Type::ByteArray || self.dyn_word(value).is_some())
            {
                // A word compares with the bytearray object itself.
                values = values
                    .into_iter()
                    .map(|value| {
                        if value.ty == Type::ByteArray {
                            self.coerce(value, Type::Dyn, expression)
                                .map(Self::dyn_object_view)
                        } else {
                            Ok(value)
                        }
                    })
                    .collect::<StdResult<_, _>>()?;
            }
        }
        if let Some(value) = self.special_comparison(&compare.ops, &values, expression)? {
            return Ok(value);
        }
        if let Some(first) = self.registered_local_start
            && let [op] = compare.ops.as_ref()
            && ir::Compare::from_operator(*op).is_some()
            && let [left, right] = values.as_slice()
        {
            let operand_types = self.graph.session.operand_types(self.module);
            let python_comparison = match op {
                ast::CmpOp::Eq | ast::CmpOp::NotEq => {
                    left.ty == Type::PythonObject
                        || right.ty == Type::PythonObject
                        || self.types.sets_with_object_keys(left.ty, right.ty)
                }
                // A Python handle can still have a checked scalar type at this
                // source operand. Keep the original objects for rich comparison.
                _ => match (left.ty, right.ty) {
                    (Type::PythonObject, Type::PythonObject) => true,
                    (Type::PythonObject, ty) => {
                        operand_types.scalar_type(&compare.operands[0]) == Some(ty)
                    }
                    (ty, Type::PythonObject) => {
                        operand_types.scalar_type(&compare.operands[1]) == Some(ty)
                    }
                    _ => false,
                },
            };
            if python_comparison {
                return Ok(registered::values::comparison(
                    compare,
                    values,
                    Some(operand_types),
                ));
            }
            if !values.iter().any(|value| {
                value.ty.builtin_scalar_name().is_some()
                    && value.viewed_local().is_some_and(|slot| slot < first)
            }) {
                self.require_registered_operation(expression)?;
            }
        }
        // A registered frame compares its caller's original scalar argument. Keep
        // the ordinary operand checks before choosing the Python result convention.
        let live_scalar_operands = self.registered_local_start.is_some()
            && values
                .iter()
                .all(|value| value.ty.builtin_scalar_name().is_some());
        if matches!(compare.ops.as_ref(), [ast::CmpOp::Eq | ast::CmpOp::NotEq])
            && values
                .iter()
                .all(|value| self.types.element(value.ty).is_some())
            && values
                .iter()
                .any(|value| matches!(&value.kind, ExprKind::List(items) if items.is_empty()))
        {
            // With one empty list, equality only compares emptiness. No elements are read.
            values = values
                .into_iter()
                .map(|list| self.truth_value(list))
                .collect();
        }
        if values.iter().any(|v| matches!(v.ty, Type::WeakProxy(_))) {
            return self.weak_proxy_comparison(values, &compare.ops, expression);
        }
        if values
            .iter()
            .any(|v| matches!(v.ty, Type::Class(id) if self.fraction_class(id)))
            && compare
                .ops
                .iter()
                .any(|op| !matches!(op, ast::CmpOp::Is | ast::CmpOp::IsNot))
        {
            return Err(self.object_builtin_error_with_checked_calls(
                "Fraction numeric comparison",
                expression,
            ));
        }
        let decimal = |value: &Expr| matches!(value.ty, Type::Class(id) if self.decimal_class(id));
        if values.iter().any(decimal) {
            for (pair, op) in values.windows(2).zip(compare.ops.iter()) {
                let unsupported_numeric_op = match op {
                    ast::CmpOp::Is | ast::CmpOp::IsNot => false,
                    ast::CmpOp::Eq | ast::CmpOp::NotEq => pair.iter().any(|v| v.ty == Type::Float),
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
                        expression,
                        "native Decimal numeric comparisons are unsupported",
                    ));
                }
            }
            return Err(
                self.object_builtin_error_with_checked_calls("Decimal comparison", expression)
            );
        }
        if let [op @ (ast::CmpOp::Eq | ast::CmpOp::NotEq)] = compare.ops.as_ref()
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
                kind: ExprKind::Compare(values, vec![*op]),
            });
        }
        if let [op @ (ast::CmpOp::Eq | ast::CmpOp::NotEq)] = compare.ops.as_ref()
            && values.iter().all(|v| v.ty == Type::SourceModule)
        {
            return Ok(Self::identity_result(values, *op == ast::CmpOp::NotEq));
        }
        if values.iter().all(|v| matches!(v.ty, Type::ForwardRef(_))) {
            if !compare
                .ops
                .iter()
                .all(|op| matches!(op, ast::CmpOp::Eq | ast::CmpOp::NotEq))
            {
                return Err(error(self.source, expression, "ForwardRef has no ordering"));
            }
            let ops = compare.ops.to_vec();
            return Ok(Expr {
                ty: Type::Bool,
                kind: ExprKind::Compare(values, ops),
            });
        }
        let mut values = self.numeric_union_comparison(values);
        if let ([left, right], [op]) = (values.as_slice(), compare.ops.as_ref())
            && let Some(result) = self.unequal_tuple_order(left, right, *op)
        {
            return Ok(result);
        }
        if let Some(result) = text::slice_equality(self.types, &mut values, &compare.ops) {
            return Ok(result);
        }
        if let Some(result) = calendar::equality(self.types, &mut values, compare.ops.as_ref()) {
            return Ok(result);
        }
        if values
            .iter()
            .any(|value| matches!(value.ty, Type::CmpKey(..)))
        {
            return self.cmp_key_chain(values, &compare.ops, expression);
        }
        if let ([left, right], [op]) = (values.as_slice(), compare.ops.as_ref())
            && let Some(result) = inspect::equality(left, right, *op)
        {
            return Ok(result);
        }
        if compare
            .ops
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
            return json::compare(values, &compare.ops, self.source, expression);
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
        if let [op @ (ast::CmpOp::Eq | ast::CmpOp::NotEq)] = compare.ops.as_ref()
            && let [left, right] = values.as_slice()
            && (matches!(left.ty, Type::Enum(_) | Type::BuiltinClass)
                || matches!(right.ty, Type::Enum(_) | Type::BuiltinClass)
                || uuid_and_scalar(left.ty, right.ty)
                || uuid_and_scalar(right.ty, left.ty))
            && left.ty != right.ty
            && [left.ty, right.ty]
                .into_iter()
                .all(|ty| self.types.payload(ty).is_none() && self.types.members(ty).is_none())
        {
            return Ok(Expr {
                ty: Type::Bool,
                kind: ExprKind::Scope {
                    body: values.into_iter().map(Statement::Expr).collect(),
                    value: Box::new(Expr::boolean(*op == ast::CmpOp::NotEq)),
                    clear: Vec::new(),
                },
            });
        }
        let scalar = |ty| match self.types.payload(ty).unwrap_or(ty) {
            Type::StrLiteral(_) => Type::Str,
            ty => ty,
        };
        if let [op @ (ast::CmpOp::Eq | ast::CmpOp::NotEq)] = compare.ops.as_ref()
            && let [left, right] = values.as_slice()
            && (self.types.payload(left.ty).is_some() || self.types.payload(right.ty).is_some())
            && matches!(scalar(left.ty), Type::Str | Type::Int)
            && scalar(left.ty) == scalar(right.ty)
        {
            return Ok(Expr {
                ty: Type::Bool,
                kind: ExprKind::Compare(values, vec![*op]),
            });
        }
        if let [left, right] = values.as_slice()
            && matches!(compare.ops.as_ref(), [ast::CmpOp::Eq | ast::CmpOp::NotEq])
            && (self.types.payload(left.ty).is_some() || self.types.payload(right.ty).is_some())
            && let ty @ (Type::IntEnum(_) | Type::StrEnum(_) | Type::Enum(_)) =
                self.types.payload(left.ty).unwrap_or(left.ty)
            && self.types.payload(right.ty).unwrap_or(right.ty) == ty
        {
            return Ok(Self::identity_result(
                values,
                compare.ops[0] == ast::CmpOp::NotEq,
            ));
        }
        if self.registered_local_start.is_none()
            && matches!(compare.ops.as_ref(), [ast::CmpOp::Eq | ast::CmpOp::NotEq])
            && let [left, right] = values.as_slice()
            && left.ty == right.ty
            && self.types.is_text_bytes_union(left.ty)
        {
            // Both tags denote exact builtins. The object comparison unwraps the other
            // tagged word itself, so only one operand needs an owning view.
            values[0] = self.coerce(left.clone(), Type::ObjectValue, expression)?;
        }
        if values.iter().any(|value| value.ty == Type::ObjectValue) {
            if !matches!(compare.ops.as_ref(), [ast::CmpOp::Eq | ast::CmpOp::NotEq])
                || !values.iter().all(|v| {
                    self.forwarding_value_supported(v.ty)
                        || self.object_value_supported(v.ty)
                        || self.types.mapping(v.ty) == Some((Type::Int, Type::Str))
                })
            {
                return Err(error(
                    self.source,
                    expression,
                    "object values support equality with scalars, tuples, typed lists, eligible dataclasses, or integer-to-string dictionaries",
                ));
            }
            let reversed = values[0].ty != Type::ObjectValue;
            let eq = Expr {
                ty: Type::Bool,
                kind: ExprKind::Builtin(Builtin::SystemExitCodeEqual { reversed }, values),
            };
            return Ok(
                if matches!(compare.ops[0], ast::CmpOp::NotEq | ast::CmpOp::IsNot) {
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
        for (&op, pair) in compare.ops.iter().zip(values.windows(2)) {
            let (ty, right) = (pair[0].ty, pair[1].ty);
            if matches!(
                op,
                ast::CmpOp::Lt | ast::CmpOp::LtE | ast::CmpOp::Gt | ast::CmpOp::GtE
            ) && (matches!(ty, Type::Deque(_)) || matches!(right, Type::Deque(_)))
            {
                return Err(self.scoped_builtin_error("collections.deque ordering", expression));
            }
            if ty == Type::Context || right == Type::Context {
                return Err(error(
                    self.source,
                    expression,
                    "Context mapping equality requires comparing arbitrary bound Python values",
                ));
            }
            if self.types.contains_module_spec(ty) || self.types.contains_module_spec(right) {
                return Err(error(
                    self.source,
                    expression,
                    "ModuleSpec rich comparison requires dynamic attribute protocol support",
                ));
            }
            // Equality can read lists with different element layouts in the Python frame.
            if ty != right
                && matches!(compare.ops.as_ref(), [ast::CmpOp::Eq | ast::CmpOp::NotEq])
                && matches!(
                    (self.types.element(ty), self.types.element(right)),
                    (Some(Type::PythonObject), Some(_)) | (Some(_), Some(Type::PythonObject))
                )
            {
                self.require_registered_operation(expression)?;
                return Ok(Expr {
                    ty: Type::Bool,
                    kind: ExprKind::Compare(values, vec![op]),
                });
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
            let numeric =
                matches!(ty, Type::Int | Type::Float) && matches!(right, Type::Int | Type::Float);
            let records = matches!(op, ast::CmpOp::Eq | ast::CmpOp::NotEq)
                && matches!(
                    (ty, right),
                    (
                        Type::Class(_) | Type::RecordUnion(_),
                        Type::Class(_) | Type::RecordUnion(_)
                    )
                );
            let tuples = matches!(op, ast::CmpOp::Eq | ast::CmpOp::NotEq)
                && matches!((ty, right), (Type::Tuple(_), Type::Tuple(_)))
                && self.types.fields(ty) == self.types.fields(right);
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
            // A set and a frozen set of one member type are equal when their members are.
            let sets = matches!(op, ast::CmpOp::Eq | ast::CmpOp::NotEq)
                && self.types.any_set_element(ty).is_some()
                && self.types.any_set_element(ty) == self.types.any_set_element(right);
            if !numeric && !records && !paths && !tuples && !variable_tuple && !dates && !sets {
                if matches!(op, ast::CmpOp::Eq | ast::CmpOp::NotEq)
                    && ty != right
                    && self.types.element(ty).is_some()
                    && self.types.element(right).is_some()
                {
                    // The other list is a comparison operand, not a destination.
                    return Err(self.scoped_builtin_error("list comparison", expression));
                }
                self.expect(ty, right, expression)?;
            }
            let strings = matches!(ty, Type::Str | Type::StrLiteral(_))
                && matches!(right, Type::Str | Type::StrLiteral(_));
            let ordered = numeric
                || strings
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
                return Err(self.unsupported_comparison(expression, ty, right));
            }
            if matches!(ty, Type::Patch(_)) {
                return Err(error(
                    self.source,
                    expression,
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
                    expression,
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
                | Type::StringKeys
                | Type::Optional(_)
                | Type::Union(_) => false,
                Type::ForwardRef(_)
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
                | Type::Set(_)
                | Type::Deque(_)
                | Type::SimpleNamespace(_)
                | Type::Bytes
                | Type::Calendar(_)
                | Type::ClockTime
                | Type::Class(_)
                | Type::RecordUnion(_)
                | Type::Bool
                | Type::None
                | Type::TimedFileHandler
                | Type::StrDescriptor(_)
                | Type::PlainObject
                | Type::PathInfo
                | Type::Poll
                | Type::Socket
                | Type::Native(_)
                | Type::ProcessSelectorClass
                | Type::Hash
                | Type::JsonDecoder
                | Type::JsonEncoder
                | Type::ZipFile
                | Type::ZipInfo
                | Type::CsvReader
                | Type::Exception
                | Type::NamedException(_)
                | Type::ObjectValue
                | Type::ReadOnlyObjectMapping
                | Type::ImportException
                | Type::TimeoutExpired
                | Type::TextIO
                | Type::StringIO
                | Type::HandlerLock
                | Type::CompletedProcess(..)
                | Type::SourceModule
                | Type::BytesIO
                | Type::BinaryIO => true,
                _ => {
                    return Err(self.unsupported_comparison(expression, ty, right));
                }
            };
            if !comparable {
                return Err(error(
                    self.source,
                    expression,
                    "container and optional value comparisons are unsupported",
                ));
            }
        }
        let result = if live_scalar_operands {
            Type::PythonObject
        } else {
            Type::Bool
        };
        let result = Expr {
            ty: result,
            kind: ExprKind::Compare(values, compare.ops.to_vec()),
        };
        Ok(self.expression_at(expression.range(), result))
    }

    /// The `Subscript` case of [`Self::non_call_value`], in its own frame.
    fn subscript_value(
        &mut self,
        expression: &ast::Expr,
        subscript: &ast::ExprSubscript,
    ) -> Result<Expr, String> {
        let (ty, kind) = {
            if let Some(ty) = self.environ_item_type(&subscript.value) {
                let key = self.expr_expected(&subscript.slice, ty)?;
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
            if let ast::Expr::Attribute(attr) = &*subscript.value
                && attr.attr.as_str() == "exceptions"
            {
                let value = self.expr(&attr.value)?;
                if value.ty == Type::Exception {
                    let index = self.expr_expected(&subscript.slice, Type::Int)?;
                    return Ok(Expr {
                        ty: Type::Exception,
                        kind: ExprKind::Builtin(
                            Builtin::process(ir::ProcessOperation::ExceptionAt),
                            vec![value, index],
                        ),
                    });
                }
            }
            if self.resolve(&subscript.value) == Some(Binding::Intrinsic(Intrinsic::Callable)) {
                return Err(self.object_builtin_error_with_checked_calls(
                    "a parameterized Callable",
                    subscript,
                ));
            }
            let list = Self::enum_text(self.expr(&subscript.value)?);
            if list.ty == Type::PythonObject {
                let key_site = self
                    .fixed_sites
                    .as_ref()
                    .map(fixed_body_source::SourceSites::next_operand);
                let key =
                    registered::values::index_key(&subscript.slice, &mut |key| self.expr(key))?;
                let value = registered::values::located(
                    expression.range(),
                    expression.start(),
                    registered::values::subscript(subscript, list, key, self.source),
                );
                if let (Some(start), Some(sites)) = (key_site, &mut self.fixed_sites) {
                    sites.subscript(subscript, start, &value);
                }
                return Ok(value);
            }
            if self.dict_or_record(list.ty).is_some() {
                return self.dict_or_record_item(list, &subscript.slice, expression);
            }
            if self.mapping_class(list.ty).is_some()
                || matches!(list.ty, Type::Class(class) if self.classes.methods[class].contains_key("__getitem__"))
            {
                let key = self.expr(&subscript.slice)?;
                return self.record_primitive(list, "__getitem__", &[key], expression);
            }
            if let Some(element) = self.types.deque_element(list.ty) {
                let index = self.integer_index(&subscript.slice)?;
                return Ok(Expr {
                    ty: element,
                    kind: ExprKind::Builtin(Builtin::DequeGet { method: false }, vec![list, index]),
                });
            }
            if let Type::Native(class) = list.ty
                && matches!(
                    class,
                    crate::netstd::NativeClass::IntArray | crate::netstd::NativeClass::FloatArray
                )
            {
                return self.array_item(class, list, &subscript.slice);
            }
            if list.ty == Type::BuiltinClass {
                // The registered initializer evaluates this subscription and
                // can raise NameError after earlier import effects have run.
                if self.module_scope && self.graph.modules[self.module].initializer_only {
                    self.graph
                        .deferred_names(self.module, subscript.slice.range());
                }
                return Err(self.object_builtin_error_with_checked_calls(
                    "a runtime generic alias",
                    subscript,
                ));
            }
            if list.ty == Type::Context {
                return self.context_subscript(list, &subscript.slice);
            }
            if list.ty == Type::ModuleNamespace {
                let key = self.expr_expected(&subscript.slice, Type::Str)?;
                return Ok(errno::op(
                    ir::ErrnoOperation::Items,
                    Type::ObjectValue,
                    vec![list, key],
                ));
            }
            if list.ty == Type::ReadOnlyObjectMapping {
                let key = self.expr_expected(&subscript.slice, Type::Str)?;
                return Ok(Expr {
                    ty: Type::ObjectValue,
                    kind: ExprKind::Builtin(Builtin::MappingObjectGet, vec![list, key]),
                });
            }
            if list.ty == Type::ObjectValue {
                let index = self.expr_expected(&subscript.slice, Type::Int)?;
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
                Type::Document(_) => self.document_map(list),
                _ => list,
            };
            if matches!(list.ty, Type::JsonRoot | Type::JsonValue | Type::JsonObject) {
                let ast::Expr::StringLiteral(key) = subscript.slice.as_ref() else {
                    let index = self.expr(&subscript.slice)?;
                    if index.ty == Type::Int {
                        return Ok(Expr {
                            ty: Type::JsonValue,
                            kind: ExprKind::Builtin(Builtin::JsonIndex, vec![list, index]),
                        });
                    }
                    return Err(error(
                        self.source,
                        expression,
                        "readonly JSON lookups require a literal string key",
                    ));
                };
                check_string(key, self.source)?;
                return Ok(json::select(
                    list,
                    Type::JsonValue,
                    Some(key.value.to_string()),
                    None,
                ));
            }
            if let ast::Expr::Slice(slice) = &*subscript.slice {
                return self.slice(list, slice, subscript.range());
            }
            if matches!(list.ty, Type::Str | Type::Bytes | Type::ByteArray) {
                let index = self.expr_expected(&subscript.slice, Type::Int)?;
                let (ty, builtin) = match list.ty {
                    Type::Str => (Type::Str, Builtin::StringGet),
                    Type::Bytes => (Type::Int, Builtin::BytesGet),
                    _ => (Type::Int, Builtin::ByteArrayGet),
                };
                return Ok(Expr {
                    ty,
                    kind: ExprKind::Builtin(builtin, vec![list, index]),
                });
            }
            if let Some((key, value)) = self.types.chainmap_entries(list.ty) {
                let key = self.expr_expected(&subscript.slice, key)?;
                return Ok(Expr {
                    ty: value,
                    kind: ExprKind::Builtin(Builtin::ChainMapGetItem, vec![list, key]),
                });
            }
            if let Some((key, value)) = self.types.mapping(list.ty) {
                return self.dict_subscript(list, &subscript.slice, key, value);
            }
            if let Some(item) = self.types.sequence_union_element(list.ty) {
                let index = self.expr_expected(&subscript.slice, Type::Int)?;
                let origin =
                    self.fixed_origin(subscript.range(), Some((subscript.value.end(), b'[')));
                let mut scope = calls::ArgumentScope::default();
                let source = scope.hold(self, list);
                let index = scope.hold(self, index);
                let read =
                    self.sequence_read(&source, item, Some((&index, Some(Box::new(origin)))));
                return Ok(scope.finish(read));
            }
            if matches!(list.ty, Type::VarTuple(_)) {
                let (literal, negative) = match &*subscript.slice {
                    ast::Expr::UnaryOp(u) if u.op == ast::UnaryOp::USub => (&*u.operand, true),
                    node => (node, false),
                };
                let position = match literal {
                    ast::Expr::NumberLiteral(n) if let ast::Number::Int(v) = &n.value => v
                        .to_string()
                        .parse::<i64>()
                        .ok()
                        .and_then(|i| if negative { i.checked_neg() } else { Some(i) }),
                    _ => None,
                };
                let element = self
                    .types
                    .display_tuple_index(list.ty, position)
                    .ok_or_else(|| {
                        error(
                            self.source,
                            &*subscript.slice,
                            "this tuple index can select different field types",
                        )
                    })?;
                let index = self.expr_expected(&subscript.slice, Type::Int)?;
                return Ok(Expr {
                    ty: element,
                    kind: ExprKind::Builtin(Builtin::TupleIndex, vec![list, index]),
                });
            }
            if let Some(fields) = self.types.fields(list.ty) {
                return self.fixed_tuple_item(list, &fields, &subscript.slice, expression);
            }
            let element = self.types.element(list.ty).ok_or_else(|| {
                error(
                    self.source,
                    expression,
                    "indexing requires a typed list or fixed tuple",
                )
            })?;
            let index = self.expr(&subscript.slice)?;
            self.expect(Type::Int, index.ty, expression)?;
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
                    Builtin::ListGet(Some(Box::new(
                        self.fixed_origin(subscript.range(), Some((subscript.value.end(), b'['))),
                    ))),
                    vec![list, index],
                ),
            )
        };
        Ok(Expr { ty, kind })
    }

    /// The `Attribute` case of [`Self::non_call_value`], in its own frame.
    fn attribute_value(
        &mut self,
        attribute: &ast::ExprAttribute,
        base_binding: Option<Binding>,
        binding: Option<Binding>,
    ) -> Result<Expr, String> {
        if attribute.attr.as_str() == "__qualname__"
            && self.registered.is_none()
            && !self.globals.registered_initializers
            && let Some(call) = attribute.value.as_call_expr()
            && self.unshadowed_builtin(&call.func, "type")
            && let [argument] = call.arguments.args.as_ref()
            && call.arguments.keywords.is_empty()
            && let Some(slot) = argument
                .as_name_expr()
                .and_then(|name| self.names.get(name.id.as_str()))
            && let Some(class) = self
                .caught_exception(*slot)
                .and_then(|caught| caught.builtin_class)
        {
            let exception = self.expr(argument)?;
            return Ok(partials::after(exception, unpacking::string(class)));
        }
        if self.boxed_deque_descriptor(attribute) {
            return Err(self.scoped_builtin_error(
                &format!("collections.deque.{}", attribute.attr.as_str()),
                attribute,
            ));
        }
        if attribute.attr.as_str() == "MISSING"
            && base_binding == Some(Binding::Intrinsic(Intrinsic::ContextToken))
        {
            return Ok(contextvars::op(
                ir::ContextOperation::Missing,
                Type::ContextMissing,
                vec![],
            ));
        }
        if matches!(attribute.attr.as_str(), "machinery" | "metadata" | "util")
            && base_binding
                == Some(Binding::IntrinsicModule(
                    crate::modules::IntrinsicModule::Importlib,
                ))
            && binding.is_none()
        {
            return Err(error(
                self.source,
                attribute,
                &format!(
                    "import importlib.{} before reading the {} attribute",
                    attribute.attr, attribute.attr
                ),
            ));
        }
        if attribute.attr.as_str() == "__name__"
            && let ast::Expr::Call(call) = &*attribute.value
            && call.arguments.keywords.is_empty()
            && let [operand @ ast::Expr::Name(_)] = call.arguments.args.as_ref()
            && self.unshadowed_builtin(&call.func, "type")
        {
            // The class of an exception value is known when the program runs.
            let state = self.local_state();
            if let Ok(value) = self.expr(operand)
                && matches!(
                    value.ty,
                    Type::Exception | Type::ImportException | Type::TimeoutExpired
                )
            {
                return Ok(Expr {
                    ty: Type::Str,
                    kind: ExprKind::Builtin(Builtin::ExceptionClassName, vec![value]),
                });
            }
            self.restore_state(state);
        }
        if let Some(class) = self.local_class(&attribute.value)? {
            let value = match attribute.attr.as_str() {
                "__name__" => class.name.as_str(),
                "__qualname__" => class.qualname.as_str(),
                "__module__" => self.runtime_module_name(self.module),
                _ => {
                    return Err(error(
                        self.source,
                        attribute,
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
        if let Some(text) = self.testcase_class_text(attribute)? {
            return Ok(text);
        }
        if base_binding == Some(Binding::Intrinsic(Intrinsic::StructTime)) {
            return self.struct_time_class_field(attribute);
        }
        if matches!(
            (base_binding, attribute.attr.as_str()),
            (
                Some(Binding::Intrinsic(Intrinsic::SplitResult { bytes: false })),
                "_encoded_counterpart"
            ) | (
                Some(Binding::Intrinsic(Intrinsic::SplitResult { bytes: true })),
                "_decoded_counterpart"
            )
        ) {
            return Err(self.scoped_builtin_error("urllib.parse result counterpart", attribute));
        }
        if let Some((origin, declaration)) = self.namedtuple_factory(base_binding) {
            if matches!(origin, crate::types::TupleOrigin::Declaration(_))
                && declaration
                    .fields
                    .iter()
                    .any(|field| field == attribute.attr.as_str())
            {
                return Err(self.scoped_builtin_error("namedtuple field descriptor", attribute));
            }
            return self.namedtuple_class_attribute(attribute, &declaration);
        }
        if let Some(method) = ir::StrDescriptor::named(attribute.attr.as_str())
            && matches!(&*attribute.value, ast::Expr::Name(n) if n.id == "str")
            && !self.names.contains_key("str")
            && base_binding.is_none()
        {
            return Ok(inspect::descriptor(method));
        }
        if attribute.attr.as_str() == "join"
            && matches!(&*attribute.value, ast::Expr::Name(n) if n.id == "str")
            && !self.names.contains_key("str")
            && base_binding.is_none()
        {
            return Ok(self.string_join_value(None));
        }
        if let Some(Binding::Intrinsic(
            stream @ (Intrinsic::Stdin | Intrinsic::OriginalStdout | Intrinsic::Stderr),
        )) = base_binding
            && matches!(attribute.attr.as_str(), "encoding" | "errors")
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
                        errors: attribute.attr.as_str() == "errors",
                    },
                    vec![],
                ),
            });
        }
        if let Some(class) = self.class_reference_with_binding(&attribute.value, || base_binding) {
            if let Some(member) = self.enum_member(class, attribute.attr.as_str()) {
                return Ok(member);
            }
            return self.class_attribute(attribute, class, None, None);
        }
        let receiver = self.expr(&attribute.value)?;
        if attribute.attr.as_str() == "__class__"
            && let Type::Class(class) = receiver.ty
            && !self.rebinds_class_attribute(class)
        {
            // `obj.__class__` is `type(obj)` when no class in the family rebinds it.
            return self.dispatch_record(class, receiver, attribute, |checker, layout, _| {
                Ok(checker.record_class_object(layout))
            });
        }
        if matches!(receiver.ty, Type::RegexPattern | Type::RegexBytesPattern) {
            let member = match attribute.attr.as_str() {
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
        if self.types.payload(receiver.ty).unwrap_or(receiver.ty) == Type::PythonObject {
            return Ok(registered::values::loaded_attribute(attribute, receiver));
        }
        if receiver.ty == Type::Float && matches!(attribute.attr.as_str(), "real" | "imag") {
            if attribute.attr.as_str() == "real" {
                return Ok(receiver);
            }
            let zero = Expr {
                ty: Type::Float,
                kind: ExprKind::Float(0.0),
            };
            return Ok(self.evaluated_receiver(Some(receiver), zero));
        }
        if let Type::WeakProxy(class) = receiver.ty
            && attribute.attr.as_str() == "__class__"
        {
            return self.dispatch_record(
                class,
                Self::weak_target(receiver),
                attribute,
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
        if self.types.has_reflected_functions()
            && matches!(receiver.ty, Type::FunctionRef | Type::Callable(_))
            && let Some(index) = typing::attribute_index(attribute.attr.as_str())
        {
            return Ok(Expr {
                ty: Type::Str,
                kind: ExprKind::Builtin(
                    Builtin::Typing(ir::TypingOperation::Attr(index)),
                    vec![receiver],
                ),
            });
        }
        if matches!(receiver.ty, Type::AnnotationValue(_)) {
            return self.annotation_attribute(receiver, attribute);
        }
        if let Type::ChainMap(id) = receiver.ty
            && attribute.attr.as_str() == "maps"
        {
            return Ok(Expr {
                ty: self.types.list(Type::Dict(id)),
                kind: ExprKind::Builtin(Builtin::ChainMapMaps, vec![receiver]),
            });
        }
        if receiver.ty == Type::SourceModule
            && matches!(attribute.attr.as_str(), "__name__" | "__file__")
        {
            return Ok(Expr {
                ty: Type::Str,
                kind: ExprKind::Builtin(
                    Builtin::SourceModuleAttribute {
                        filename: attribute.attr.as_str() == "__file__",
                    },
                    vec![receiver],
                ),
            });
        }
        if attribute.attr.as_str() == "default_factory"
            && self.types.is_default_list_dict(receiver.ty)
        {
            return self.default_factory(receiver, attribute);
        }
        if let Type::ForwardRef(layout) = receiver.ty {
            return self.forward_ref_attribute(layout, receiver, attribute);
        }
        if let Some(field) = self.partial_attribute(&receiver, attribute.attr.as_str()) {
            return Ok(field);
        }
        if let Type::Placeholder(kind) = receiver.ty {
            let result = match (kind, attribute.attr.as_str()) {
                (ir::PlaceholderKind::Value, "__class__") => {
                    partials::singleton(ir::PlaceholderKind::Class)
                }
                (ir::PlaceholderKind::Class, "__class__") => {
                    annotations::builtin_type("type").unwrap()
                }
                (ir::PlaceholderKind::Class, "__name__" | "__qualname__") => {
                    unpacking::string("_PlaceholderType")
                }
                (ir::PlaceholderKind::Class, "__module__") => unpacking::string("functools"),
                _ => {
                    return Err(error(
                        self.source,
                        attribute,
                        "unsupported Placeholder attribute",
                    ));
                }
            };
            return Ok(partials::after(receiver, result));
        }
        if let Type::CmpKey(frame, bound) = receiver.ty
            && attribute.attr.as_str() == "obj"
        {
            return Ok(self.cmp_key_obj(receiver, frame, bound));
        }
        if receiver.ty == Type::BuiltinClass
            && matches!(
                attribute.attr.as_str(),
                "__name__" | "__qualname__" | "__module__"
            )
        {
            return Ok(Expr {
                ty: Type::Str,
                kind: ExprKind::Builtin(
                    Builtin::ClassNamePart {
                        module: attribute.attr.as_str() == "__module__",
                    },
                    vec![receiver],
                ),
            });
        }
        if let Type::StrDescriptor(method) = receiver.ty {
            return self.descriptor_attribute(receiver, method, attribute);
        }
        if receiver.ty == Type::SysImplementation {
            let index = crate::version::IMPLEMENTATION
                .iter()
                .position(|&name| name == attribute.attr.as_str())
                .ok_or_else(|| {
                    error(
                        self.source,
                        attribute,
                        "unknown sys.implementation attribute",
                    )
                })?;
            return Ok(Expr {
                ty: crate::version::implementation_fields(self.types)[index],
                kind: ExprKind::Field(Box::new(receiver), index),
            });
        }
        if let Some(field) = self.url_property(&receiver, attribute.attr.as_str()) {
            return Ok(field);
        }
        if let Some(declaration) = self.types.tuple_metadata(receiver.ty) {
            if self.types.time_attributes(receiver.ty).is_some() {
                return self.struct_time_field(receiver, attribute, &declaration);
            }
            if self.types.is_stat_result(receiver.ty) {
                return self.stat_result_attribute(receiver, attribute, &declaration);
            }
            return self.namedtuple_instance_attribute(attribute, receiver, &declaration);
        }
        if receiver.ty == Type::Str && attribute.attr.as_str() == "join" {
            return Ok(self.string_join_value(Some(receiver)));
        }
        if matches!(
            receiver.ty,
            Type::Str | Type::StrLiteral(_) | Type::StrEnum(_)
        ) && imre_ast::strings::STR_METHODS.contains(&attribute.attr.as_str())
        {
            return Err(self.object_builtin_error(
                &format!("bound str.{}", attribute.attr.as_str()),
                attribute,
            ));
        }
        if receiver.ty == Type::JsonDecoder && attribute.attr.as_str() == "decode" {
            return self.json_load_callable(Some(receiver), None, attribute);
        }
        if receiver.ty == Type::FrozenStrings && attribute.attr.as_str() == "__contains__" {
            return Ok(self.builtin_callable(
                Some(receiver),
                Builtin::SetContains,
                vec![Type::Str],
                Type::Bool,
            ));
        }
        if attribute.attr.as_str() == "reverse" && self.types.element(receiver.ty).is_some() {
            return Ok(self.builtin_callable(
                Some(receiver),
                Builtin::ListReverse,
                Vec::new(),
                Type::None,
            ));
        }
        if matches!(attribute.attr.as_str(), "keys" | "values" | "items")
            && self.types.mapping(receiver.ty).is_some()
        {
            return Err(self.scoped_builtin_error("bound dictionary view method", attribute));
        }
        if let Some(element) = self.types.deque_element(receiver.ty) {
            return self.deque_attribute(attribute, receiver, element);
        }
        if let Type::NamedException(class) = receiver.ty
            && attribute.attr.as_str() == "args"
        {
            let field = self.classes.declarations.definitions[class].exception_argument_slot();
            if self.exception_tuple_slot(class) {
                return Ok(Expr {
                    ty: Type::ObjectValue,
                    kind: ExprKind::Field(Box::new(Self::exception_record(receiver)), field),
                });
            }
            let message = Expr {
                ty: self.types.optional(Type::Str),
                kind: ExprKind::Field(
                    Box::new(Self::exception_record(receiver)),
                    self.classes.fields[class].len() - 1,
                ),
            };
            return Ok(Expr {
                ty: self.types.tuple(vec![Type::Str]),
                kind: ExprKind::Tuple(vec![Expr {
                    ty: Type::Str,
                    kind: ExprKind::Unwrap(Box::new(message)),
                }]),
            });
        }
        if attribute.attr.as_str() == "__traceback__"
            && matches!(
                receiver.ty,
                Type::Exception
                    | Type::ImportException
                    | Type::TimeoutExpired
                    | Type::NamedException(_)
            )
        {
            return Err(
                self.object_builtin_error_with_checked_calls("exception.__traceback__", attribute)
            );
        }
        let receiver = if matches!(
            attribute.attr.as_str(),
            "__cause__" | "__suppress_context__"
        ) && matches!(receiver.ty, Type::NamedException(_))
        {
            self.coerce(receiver, Type::Exception, attribute)?
        } else {
            Self::exception_record(receiver)
        };
        let receiver = self.checked_record_receiver(Self::weak_target(receiver), attribute);
        if self.types.is_record_union(receiver.ty) {
            return self.dispatch_union(receiver, attribute, |checker, member| {
                checker.union_member_attribute(attribute, member)
            });
        }
        if let Type::IntEnum(class) | Type::StrEnum(class) | Type::Enum(class) = receiver.ty {
            match attribute.attr.as_str() {
                "name" => {
                    return Ok(Expr {
                        ty: Type::Str,
                        kind: ExprKind::Builtin(Builtin::StrEnumName, vec![receiver]),
                    });
                }
                "value" if matches!(receiver.ty, Type::IntEnum(_)) => {
                    return Ok(Self::enum_integer(receiver));
                }
                // An ordinary Enum of integers reads the integer of its member.
                "value"
                    if self.classes.declarations.definitions[class]
                        .enum_members
                        .as_ref()
                        .is_some_and(|m| m.plain && !m.http_members.is_empty()) =>
                {
                    return Ok(Expr {
                        ty: Type::Int,
                        kind: ExprKind::Builtin(Builtin::IntEnumValue, vec![receiver]),
                    });
                }
                "phrase"
                    if matches!(receiver.ty, Type::IntEnum(_))
                        && self.classes.declarations.definitions[class]
                            .enum_members
                            .as_ref()
                            .is_some_and(|m| m.http.is_some()) =>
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
                        kind: ExprKind::Builtin(Builtin::HttpEnumDescription, vec![receiver]),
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
            return Ok(self.errno_attribute(receiver, attribute.attr.as_str()));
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
        if receiver.ty == Type::CsvReader && attribute.attr.as_str() == "line_num" {
            return Ok(Expr {
                ty: Type::Int,
                kind: ExprKind::Builtin(Builtin::CsvLineNumber, vec![receiver]),
            });
        }
        if receiver.ty == Type::CodecInfo && attribute.attr.as_str() == "name" {
            return Ok(Expr {
                ty: Type::Str,
                kind: ExprKind::Builtin(Builtin::CodecName, vec![receiver]),
            });
        }
        if receiver.ty == Type::CodecInfo && attribute.attr.as_str() == "streamwriter" {
            return Ok(codecs::writer(
                ir::WriterOperation::Class,
                Type::CodecWriterClass,
                vec![receiver],
            ));
        }
        if matches!(receiver.ty, Type::CodecWriterClass | Type::CodecWriter) {
            let (op, ty) = match (receiver.ty, attribute.attr.as_str()) {
                (_, "encoding") => (ir::WriterOperation::Encoding, Type::Str),
                (Type::CodecWriter, "errors") => (ir::WriterOperation::Errors, Type::Str),
                (Type::CodecWriter, "stream") => (ir::WriterOperation::Stream, Type::BinaryIO),
                _ => {
                    return Err(error(
                        self.source,
                        attribute,
                        "unsupported stream writer attribute",
                    ));
                }
            };
            return Ok(codecs::writer(op, ty, vec![receiver]));
        }
        if receiver.ty == Type::Hash {
            return self.hash_attribute(receiver, attribute);
        }
        if let Type::Native(class) = receiver.ty {
            return self.native_attribute(class, receiver, attribute);
        }
        if receiver.ty == Type::JsonDecoder && attribute.attr.as_str() == "memo" {
            return Ok(Expr {
                ty: self.types.dict(Type::Str, Type::Str),
                kind: ExprKind::Builtin(Builtin::JsonDecoderMemo, vec![receiver]),
            });
        }
        if calendar::boxed_member(receiver.ty, attribute.attr.as_str())
            || calendar::date_isoformat(receiver.ty, attribute.attr.as_str())
        {
            return Err(self.object_runtime_export("datetime instance member", attribute));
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
            if receiver.ty == Type::Exception {
                // The codec, interval and reason of a Unicode error. The failed
                // input is str or bytes by the error's class.
                let field = match attribute.attr.as_str() {
                    "encoding" => Some((0, Type::Str)),
                    "start" => Some((2, Type::Int)),
                    "end" => Some((3, Type::Int)),
                    "reason" => Some((4, Type::Str)),
                    "object" => {
                        return Err(
                            self.scoped_builtin_error("Unicode exception attributes", attribute)
                        );
                    }
                    _ => None,
                };
                if let Some((field, ty)) = field {
                    return Ok(Expr {
                        ty,
                        kind: ExprKind::Builtin(Builtin::UnicodeErrorField(field), vec![receiver]),
                    });
                }
            }
            if attribute.attr.as_str() == "args"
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
            let (ty, builtin) = match attribute.attr.as_str() {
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
                            self.types
                                .union(&[Type::Str, Type::Bytes, Type::Path])
                                .unwrap(),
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
                    return Err(self.scoped_builtin_error("an iterator result", attribute));
                }
                "args" => (Type::ObjectValue, Builtin::ExceptionArgs),
                "code" => (Type::ObjectValue, Builtin::SystemExitCode),
                "msg" => (Type::Str, Builtin::JsonErrorField(0)),
                "doc" => (Type::Str, Builtin::JsonErrorField(1)),
                "pos" => (Type::Int, Builtin::JsonErrorField(2)),
                "lineno" => (Type::Int, Builtin::JsonErrorField(3)),
                "colno" => (Type::Int, Builtin::JsonErrorField(4)),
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
                .ok_or_else(|| error(self.source, attribute, "unsupported exception attribute"))?,
            };
            return Ok(Expr {
                ty,
                kind: ExprKind::Builtin(builtin, vec![receiver]),
            });
        }
        if let Some(value) = self.context_attribute(&receiver, attribute.attr.as_str()) {
            return Ok(value);
        }
        if receiver.ty == Type::StringIO
            && let Some(value) = self.string_io_attribute(&receiver, attribute.attr.as_str())
        {
            return Ok(value);
        }
        if matches!(
            attribute.attr.as_str(),
            "buffer" | "write_through" | "line_buffering"
        ) && self.types.payload(receiver.ty).unwrap_or(receiver.ty) == Type::TextIO
        {
            return Err(self.scoped_builtin_error("text stream buffer", attribute));
        }
        if matches!(attribute.attr.as_str(), "encoding" | "errors")
            && matches!(
                self.types.payload(receiver.ty).unwrap_or(receiver.ty),
                Type::TextIO | Type::TextOutput
            )
        {
            return Ok(Expr {
                ty: self.types.optional(Type::Str),
                kind: ExprKind::Builtin(
                    Builtin::TextMetadata {
                        errors: attribute.attr.as_str() == "errors",
                    },
                    vec![self.optional_stream(receiver, attribute.attr.as_str())],
                ),
            });
        }
        if receiver.ty == Type::TextOutput && attribute.attr.as_str() == "closed" {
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
            Type::TextIO | Type::StringIO | Type::BinaryIO | Type::BytesIO
        ) && attribute.attr.as_str() == "closed"
        {
            return Ok(Expr {
                ty: Type::Bool,
                kind: ExprKind::Builtin(Builtin::TextClosed, vec![receiver]),
            });
        }
        if matches!(attribute.attr.as_str(), "object" | "multiple")
            && let Type::Class(class) = receiver.ty
            && self.bundled_mock_class(class, "_PatchFactory")
        {
            return Err(self.object_runtime_export(
                &format!("unittest.mock.patch.{}", attribute.attr.as_str()),
                attribute,
            ));
        }
        if matches!(attribute.attr.as_str(), "args" | "kwargs")
            && self.mock_call_record(receiver.ty)
        {
            return Err(self.object_runtime_export("unittest.mock call tuple", attribute));
        }
        if let Some(field) = self.setup_field(receiver.ty, attribute.attr.as_str()) {
            return self.read_setup_field(receiver, attribute, field);
        }
        if let Type::Class(class) = receiver.ty
            && (self.classes.methods[class].contains_key(attribute.attr.as_str())
                // An abstract property or method is supplied by every concrete layout.
                || (self.classes.has_concrete_subclasses(class)
                    && self.classes.declarations.definitions[class]
                        .abstract_methods
                        .contains(attribute.attr.as_str()))
                || (attribute.attr.as_str() == "__float__" && self.decimal_class(class))
                || matches!(
                    self.classes.declarations.definitions[class]
                        .static_bindings
                        .get(attribute.attr.as_str()),
                    Some(
                        crate::classes::ClassValue::Runtime { .. }
                            | crate::classes::ClassValue::String(_)
                            | crate::classes::ClassValue::Strings { .. }
                    )
                ))
        {
            return self.class_attribute(attribute, class, Some(receiver), None);
        }
        if let Type::Class(class) = receiver.ty
            && self.native_mock(class)
            && !Self::mock_state_member(attribute.attr.as_str())
            && !self.classes.declarations.definitions[class]
                .fields
                .iter()
                .any(|field| field.name == attribute.attr.as_str())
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
                Kind::ScopedObject,
                attribute,
                "using this definition as a value requires object dispatch",
            ));
        }
        if receiver.ty == Type::BuiltinClass
            && imre_ast::strings::STR_METHODS.contains(&attribute.attr.as_str())
            && self.graph.session.is_known_class(
                self.module,
                &attribute.value,
                ty_python_semantic::types::KnownClass::Str,
            )
        {
            return Err(self.scoped_builtin_error("str method descriptor", attribute));
        }
        if let Some(word) = self.dyn_word(&receiver)
            && !self.dyn_member_classes(attribute.attr.as_str()).is_empty()
            && self.dynamic_fallback(attribute, selectors::FIXED_CLASS_FIELD)
        {
            // The class of the receiver selects the member when the program runs.
            return self.dyn_attribute(word, attribute);
        }
        if receiver.ty == Type::Range
            && let Some(field) = ["start", "stop", "step"]
                .iter()
                .position(|name| *name == attribute.attr.as_str())
        {
            // A range keeps the three integers it was built from.
            let slot = self.hidden(Type::Range);
            return Ok(Expr {
                ty: Type::Int,
                kind: ExprKind::Scope {
                    body: vec![Statement::Assign(slot, receiver)],
                    value: Box::new(Expr {
                        ty: Type::Int,
                        kind: ExprKind::Field(Box::new(self.local(slot)), field),
                    }),
                    clear: vec![slot],
                },
            });
        }
        let (receiver, field, ty) = self.field_value(attribute, receiver)?;
        if let Some(name) = attribute.value.as_name_expr()
            && (self.present_reads.contains(&attribute.range())
                || self
                    .names
                    .get(name.id.as_str())
                    .is_some_and(|&slot| self.present_fields.contains(&(slot, field))))
            && let Some(payload) = self.types.payload(ty)
        {
            return Ok(Expr {
                ty: payload,
                kind: ExprKind::Unwrap(Box::new(Expr {
                    ty,
                    kind: ExprKind::Field(Box::new(receiver), field),
                })),
            });
        }
        let value = Expr {
            ty,
            kind: ExprKind::Field(Box::new(receiver), field),
        };
        if let Some(sites) = &mut self.fixed_sites
            && sites.wrapper_fields
        {
            sites.field(attribute, &value);
        }
        Ok(value)
    }

    fn call(&mut self, mut call: &ast::ExprCall) -> Result<Expr, String> {
        let live = match &*call.func {
            ast::Expr::Attribute(field) => self
                .live_module_binding(&field.value)
                .map(|receiver| registered::values::loaded_attribute(field, receiver)),
            target => self.live_module_binding(target),
        };
        if let Some(callee) = live {
            return self.call_live_target(call, callee);
        }
        if self.module_scope
            && (self.globals.registered_initializers
                || self
                    .unrepresented
                    .borrow()
                    .as_ref()
                    .is_some_and(Failure::is_object))
            && call.arguments.is_empty()
            && self.unshadowed_builtin(&call.func, "globals")
        {
            // A registered initializer owns this namespace, including when the fixed
            // entry has already declined an operand and is checking the remaining stores.
            self.namespace_calls.insert(call.range());
            return Ok(registered::values::name_call(call, "globals", vec![]));
        }
        if self.graph.session.fixed_exec_call(self.module, call) {
            let refusal = self.scoped_builtin_error("exec", call);
            if self.registered.is_none()
                && self.namespace.is_none()
                && let Some(sites) = &mut self.fixed_sites
                && call.arguments.keywords.is_empty()
                && let [operand @ ast::Expr::StringLiteral(_)] = call.arguments.args.as_ref()
                && let Ok(Some(text)) = literals::unsigned_scalar(operand, self.source)
            {
                // Keep the checked text and the live callee at the original call site.
                // Literal linking uses that same site after initializer checks select startup.
                sites.leaf(operand.range(), &text);
                if self.missing_operation(&refusal) {
                    return Ok(self.exec_with_operand(call, text, None));
                }
            }
            return Err(refusal);
        }
        if self.unshadowed_builtin(&call.func, "range") {
            return self.range_value(call);
        }
        if self.unshadowed_builtin(&call.func, "__import__")
            && call
                .arguments
                .find_argument_value("name", 0)
                .is_some_and(|name| !matches!(name, ast::Expr::StringLiteral(_)))
        {
            return Err(self.scoped_builtin_error("__import__", call));
        }
        if self.unshadowed_builtin(&call.func, "getattr")
            && call.arguments.keywords.is_empty()
            && let [owner, ast::Expr::StringLiteral(key)]
            | [owner, ast::Expr::StringLiteral(key), _] = call.arguments.args.as_ref()
            && self.resolve(owner)
                == Some(Binding::IntrinsicModule(
                    crate::modules::IntrinsicModule::Time,
                ))
            && let Some(Binding::Intrinsic(Intrinsic::ScopedObjectExport(export))) =
                crate::modules::IntrinsicModule::Time.symbol(key.value.to_str())
        {
            return Err(self.scoped_builtin_error(export, call));
        }
        if let Some(method) = self.boxed_descriptor(&call.func) {
            if matches!(method, "re.Pattern.findall" | "re.Pattern.split") {
                return self.compiled_regex_collection(call, method == "re.Pattern.split", method);
            }
            return Err(self.scoped_builtin_error(method, call));
        }
        if let Some(local) = self.local_class(&call.func)?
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

        if let Some(name) = self.boxed_builtin_callable(&call.func) {
            if name == "exec"
                && self
                    .graph
                    .session
                    .is_stdlib_function(self.module, &call.func, "builtins", name)
                && call.arguments.keywords.is_empty()
                && let [operand] = call.arguments.args.as_ref()
                && self.graph.session.scalar_type(self.module, operand) == Some(Type::Str)
            {
                match self.expr(operand) {
                    Ok(source) if source.ty == Type::Str => {
                        return Ok(self.exec_with_operand(call, source, Some(operand.range())));
                    }
                    Err(error) if !error.is_object() => return Err(error),
                    _ => {}
                }
            }
            return Err(self.scoped_builtin_error(name, call));
        }
        let binding = self.resolve(&call.func);
        self.check_module_member(&call.func, binding, |receiver| self.resolve(receiver))?;
        if binding == Some(Binding::Intrinsic(Intrinsic::BuiltinsAscii)) {
            return self.ascii_call(call);
        }
        if let Some(registration) = self.immediate_registration(call)? {
            return Ok(registration);
        }
        if call
            .func
            .as_name_expr()
            .is_some_and(|n| n.id == "object" && !self.names.contains_key("object"))
            && binding.is_none()
            && call.arguments.args.is_empty()
            && call.arguments.keywords.is_empty()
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
        let mut chain = Vec::new();
        while binding.is_none()
            && let ast::Expr::Attribute(method) = &*call.func
            && let ast::Expr::Call(inner) = &*method.value
            && inner.func.is_attribute_expr()
            && self.resolve(&inner.func).is_none()
            // A receiver an enclosing member switch selects on is read from its local,
            // and a call that may select among members is lowered as an operation.
            && self.member_field(&method.value).is_none()
            && !self.may_select(&method.value)
            && !call.arguments.args.iter().any(ast::Expr::is_starred_expr)
            && call.arguments.keywords.iter().all(|kw| kw.arg.is_some())
        {
            chain.push(call);
            call = inner;
        }
        let mut value = self.call_with_binding(call, None, binding)?;
        for call in chain.into_iter().rev() {
            if matches!(value.ty, Type::StrLiteral(_)) {
                value = literals::view(value, Type::Str);
            }
            value = self.call_with_binding(call, Some(value), None)?;
        }
        Ok(value)
    }

    fn call_on(&mut self, call: &ast::ExprCall, receiver: Option<Expr>) -> Result<Expr, String> {
        let binding = self.resolve(&call.func);
        self.call_with_binding(call, receiver, binding)
    }

    fn call_with_binding(
        &mut self,
        call: &ast::ExprCall,
        mut receiver: Option<Expr>,
        binding: Option<Binding>,
    ) -> Result<Expr, String> {
        if binding == Some(Binding::Intrinsic(Intrinsic::BuiltinsLen))
            || self.graph.mutable_builtin_len && self.unshadowed_len(&call.func)
        {
            let callable = self.builtin_len();
            return self.invoke(call, callable);
        }
        if receiver.is_none()
            && let ast::Expr::Call(config) = &*call.func
            && self.resolve(&config.func) == Some(Binding::Intrinsic(Intrinsic::Wraps))
        {
            return self.apply_wraps(config, call);
        }
        if receiver.is_none()
            && binding == Some(Binding::Intrinsic(Intrinsic::DefaultDict))
            && let Some(arguments) = call.arguments.args.split_first()
            && !self.local_collection_root(&call.func)
            && let Some(raised) = self.defaultdict_factory_error(call, arguments, Type::None)?
        {
            return Ok(raised);
        }
        if let ast::Expr::Attribute(method) = &*call.func
            && method.attr.as_str() == "fromhex"
            && (self.unshadowed_builtin(&method.value, "bytes")
                || self.unshadowed_builtin(&method.value, "bytearray"))
        {
            return Err(self.object_builtin_error("fromhex", call));
        }
        if let ast::Expr::Attribute(method) = &*call.func
            && matches!(method.attr.as_str(), "fromhex" | "hex")
            && self.unshadowed_builtin(&method.value, "float")
        {
            return Err(self.scoped_builtin_error(&format!("float.{}", method.attr), call));
        }
        if receiver.is_none()
            && let ast::Expr::Attribute(method) = call.func.as_ref()
            && let Some(name) = self.boxed_set_method(method, None)
        {
            return Err(self.object_builtin_error(name, call));
        }
        if receiver.is_none()
            && let Some(result) = self.fromkeys_call(call, None)?
        {
            return Ok(result);
        }
        if receiver.is_none()
            && matches!(&*call.func,ast::Expr::Name(n) if n.id.as_str()=="len")
            && !self.names.contains_key("len")
            && binding.is_none()
            && call.arguments.keywords.is_empty()
            && let [arg] = call.arguments.args.as_ref()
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
            let [values] = call.arguments.args.as_ref() else {
                return Err(error(self.source, call, "expected a mock call list"));
            };
            let values = self.expr(values)?;
            if !matches!(self.types.element(values.ty), Some(Type::Class(c)) if self.bundled_mock_class(c, "_Call"))
            {
                return Err(error(self.source, call, "expected a mock call list"));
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
        if call.arguments.keywords.iter().any(|kw| kw.arg.is_none()) {
            let mut normalized = call.clone();
            normalized.arguments.keywords.retain(|kw| {
                if kw.arg.is_some() {
                    return true;
                }
                match &kw.value {
                    ast::Expr::Dict(d) if d.items.is_empty() => false,
                    ast::Expr::Name(n)
                        if self.graph.empty_keywords.contains(self.module, n)
                            && self
                                .names
                                .get(n.id.as_str())
                                .is_some_and(|slot| self.assigned.contains(slot)) =>
                    {
                        false
                    }
                    _ => true,
                }
            });
            if normalized.arguments.keywords.len() != call.arguments.keywords.len() {
                return self.call_on(&normalized, receiver);
            }
        }
        if self.unshadowed_builtin(&call.func, "dict") {
            return self.dict_constructor(call, None);
        }
        if call.arguments.keywords.iter().any(|kw| kw.arg.is_none())
            && !call.arguments.args.iter().any(ast::Expr::is_starred_expr)
        {
            // An import exception binds each display before initializing its fields.
            if let Some(kind) = self.exception_category_with_binding(&call.func, || binding)
                && self.is_import_error(kind)
                && self
                    .class_reference_with_binding(&call.func, || binding)
                    .is_none()
            {
                return self.import_error(call, kind, None);
            }
            if let ast::Expr::Attribute(method) = &*call.func
                && method.attr.as_str() == "__init__"
                && crate::classes::super_method(call).is_none()
                && self.class_reference(&method.value).is_none()
                && self.exception_category(&method.value).is_none()
                && binding.is_none()
            {
                let target = match receiver.take() {
                    Some(value) => value,
                    None => self.expr(&method.value)?,
                };
                if target.ty == Type::ImportException {
                    return self.import_error(call, 41, Some(target));
                }
                receiver = Some(target);
            }
        }
        // A saved positional ABI has no unpacking binder. Check the original
        // displays before keyword lowering replaces them with synthetic names.
        if binding.is_none()
            && calls::has_unpacking(call)
            && let Some(name) = call.func.as_name_expr()
            && let Some(&slot) = self.names.get(name.id.as_str())
            && matches!(self.locals[slot], Type::Callable(_))
            && (calls::starred(call) || self.saved_method(self.locals[slot]).is_none())
            && self
                .graph
                .session
                .operand_types(self.module)
                .binds_saved_spread(call)
        {
            return Err(self.scoped_builtin_error("saved callable argument unpacking", call));
        }
        if let Some(expanded) = self.expand_closed_call(call) {
            return self.call_on(&expanded, receiver);
        }
        if processes::boxed_launch_keywords(call)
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
            return Err(self.scoped_builtin_error("subprocess launch keywords", call));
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

    fn dict_subscript(
        &mut self,
        mapping: Expr,
        index: &ast::Expr,
        key: Type,
        value: Type,
    ) -> Result<Expr, String> {
        // Reading an ordinary enum-keyed dictionary may probe with an equal integer.
        // A default factory can insert the supplied key, which changes its stored type.
        let integer = (matches!(key, Type::IntEnum(_))
            && !self.types.is_default_list_dict(mapping.ty)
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
        call: &ast::ExprCall,
        receiver: Expr,
        args: &[ast::Expr],
    ) -> Result<Expr, String> {
        if !args.is_empty() || !call.arguments.keywords.is_empty() {
            return Err(error(
                self.source,
                call,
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
                call,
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
        call: &ast::ExprCall,
        receiver: Expr,
        args: &[ast::Expr],
    ) -> Result<Expr, String> {
        self.reject_builtin_keywords(call)?;
        let Some((key_type, value_type)) = self.types.mapping(receiver.ty) else {
            return Err(error(
                self.source,
                call,
                "dict.setdefault requires a dictionary",
            ));
        };
        let [key, rest @ ..] = args else {
            return Err(error(self.source, call, "dict.setdefault requires a key"));
        };
        let declaration = self.value_declaration(&receiver);
        let owner = self.inferred_storage(&receiver);
        let key = match &owner {
            Some(owner) => self.inserted_operand(owner, true, key, key_type)?,
            None => self.expr_expected_from(key, key_type, declaration)?,
        };
        let value = match (rest, &owner) {
            ([default], Some(owner)) => self.inserted_operand(owner, false, default, value_type)?,
            ([default], None) => self.expr_expected_from(default, value_type, declaration)?,
            ([], _) => self
                .container_store(owner.as_deref(), false, Expr::none(), value_type, call)
                .map_err(|e| e.expected_from(declaration, call.range()))?,
            _ => {
                return Err(error(
                    self.source,
                    call,
                    "dict.setdefault takes at most two arguments",
                ));
            }
        };
        Ok(Expr {
            ty: value_type,
            kind: ExprKind::Builtin(Builtin::DictSetDefault, vec![receiver, key, value]),
        })
    }

    /// A direct `dict.keys()` operand roots the mapping until the operation.
    /// Other methods called `keys` still use ordinary class/module dispatch.
    fn union_operand(&mut self, source: &ast::Expr) -> Result<(Expr, Option<Type>), String> {
        let mut view = false;
        let value = match source {
            ast::Expr::Call(call) if matches!(&*call.func, ast::Expr::Attribute(attr) if attr.attr.as_str() == "keys") => {
                self.call_with_key_view(call, self.resolve(&call.func), Some(&mut view), None)?
            }
            _ => self.expr(source)?,
        };
        let key = if view {
            self.types.mapping(value.ty).map(|(key, _)| key)
        } else {
            self.types.any_set_element(value.ty)
        };
        Ok((value, key))
    }

    fn call_with_key_view(
        &mut self,
        call: &ast::ExprCall,
        binding: Option<Binding>,
        key_view: Option<&mut bool>,
        receiver: Option<Expr>,
    ) -> Result<Expr, String> {
        let mut receiver = receiver;
        if let Some(done) = self.call_with_receiver(call, binding, &mut receiver)? {
            return Ok(done);
        }
        if let Some(done) = self.call_with_intrinsic(call, binding)? {
            return Ok(done);
        }
        self.call_with_constructor(call, binding, key_view, receiver)
    }

    /// Method, receiver and builtin-collection calls of [`Self::call_with_key_view`].
    fn call_with_receiver(
        &mut self,
        call: &ast::ExprCall,
        binding: Option<Binding>,
        receiver: &mut Option<Expr>,
    ) -> Result<Option<Expr>, String> {
        if let Some((origin, declaration)) = self.namedtuple_factory(binding) {
            return self.namedtuple_call(origin, &declaration, call).map(Some);
        }
        if binding == Some(Binding::Intrinsic(Intrinsic::NamedTuple))
            && !self.local_collection_root(&call.func)
        {
            return Err(self.scoped_builtin_error("collections.namedtuple", call));
        }
        if let Some((method, name)) = crate::classes::super_method(call)
            && self.unshadowed_builtin(name, "super")
        {
            if let Some(target) = self.combined_super(method.attr.as_str()) {
                return self.call_combined_super(call, method, target).map(Some);
            }
            if method.attr.as_str() == "__init__" {
                return self.call_super_initializer(call).map(Some);
            }
            if let Some(owner) = self.super_method_owner
                && let Some(storage) = self.classes.declarations.definitions[owner].storage_base
            {
                let first = self.classes.declarations.definitions[owner].bases[0];
                let base = if self.classes.methods[first].contains_key(method.attr.as_str()) {
                    first
                } else {
                    storage
                };
                return self.call_super_method(call, method, base).map(Some);
            }
        }
        if let Some(expr) = self.call_direct_base_initializer(call)? {
            return Ok(Some(expr));
        }
        if let Some(expr) = self.explicit_exception_initializer(call)? {
            return Ok(Some(expr));
        }
        if let ast::Expr::Attribute(method) = &*call.func
            && method.attr.as_str() == "__missing__"
            && self.resolve(&method.value) == Some(Binding::Intrinsic(Intrinsic::DefaultDict))
        {
            let Some((owner, rest)) = call.arguments.args.split_first() else {
                return Err(error(
                    self.source,
                    call,
                    "defaultdict.__missing__ requires a receiver",
                ));
            };
            let receiver = self.expr(owner)?;
            return self.defaultdict_missing(call, receiver, rest).map(Some);
        }
        if let ast::Expr::Attribute(method) = &*call.func
            && method.attr.as_str() == "most_common"
            && self.resolve(&method.value) == Some(Binding::Intrinsic(Intrinsic::Counter))
        {
            return self.counter_most_common(call, None).map(Some);
        }
        if let ast::Expr::Attribute(method) = &*call.func
            && matches!(method.attr.as_str(), "subtract" | "update")
            && self.resolve(&method.value) == Some(Binding::Intrinsic(Intrinsic::Counter))
            && !calls::starred(call)
        {
            let op = if method.attr.as_str() == "subtract" {
                Binary::Subtract
            } else {
                Binary::Add
            };
            return self
                .counter_unbound_update(call, op, method.attr.as_str())
                .map(Some);
        }
        if let ast::Expr::Attribute(method) = &*call.func
            && method.attr.as_str() == "elements"
            && self.resolve(&method.value) == Some(Binding::Intrinsic(Intrinsic::Counter))
        {
            return self.counter_elements(call, None).map(Some);
        }
        if let ast::Expr::Attribute(attribute) = &*call.func
            && self.boxed_deque_descriptor(attribute)
        {
            return self
                .boxed_deque_call(attribute.attr.as_str(), call)
                .map(Some);
        }
        if let ast::Expr::Attribute(method) = &*call.func
            && method.attr.as_str() == "__len__"
            && self
                .graph
                .session
                .is_builtin_sequence_class(self.module, &method.value)
        {
            return Err(self.scoped_builtin_error("sequence length descriptor", call));
        }
        if let ast::Expr::Attribute(method) = &*call.func
            && method.attr.as_str() == "reverse"
        {
            if self.unshadowed_builtin(&method.value, "list") {
                return self
                    .sequence_reverse(stdlib::ReverseSequence::List, None, call)
                    .map(Some);
            }
            if self.resolve(&method.value) == Some(Binding::Intrinsic(Intrinsic::Deque)) {
                return self
                    .sequence_reverse(stdlib::ReverseSequence::Deque, None, call)
                    .map(Some);
            }
        }
        if let ast::Expr::Attribute(method) = &*call.func
            && method.attr.as_str() == "popitem"
            && self.unshadowed_builtin(&method.value, "dict")
        {
            let Some((owner, rest)) = call.arguments.args.split_first() else {
                return Err(error(
                    self.source,
                    call,
                    "unbound dict.popitem requires a receiver",
                ));
            };
            let receiver = self.expr(owner)?;
            return self.dict_popitem(call, receiver, rest).map(Some);
        }
        if let ast::Expr::Attribute(method) = &*call.func
            && matches!(method.attr.as_str(), "clear" | "setdefault")
            && (self.unshadowed_builtin(&method.value, "dict")
                || (method.attr.as_str() == "clear"
                    && self.unshadowed_builtin(&method.value, "list"))
                || matches!(
                    self.resolve(&method.value),
                    Some(Binding::Intrinsic(
                        Intrinsic::Counter | Intrinsic::DefaultDict | Intrinsic::OrderedDict
                    ))
                ))
        {
            self.reject_builtin_keywords(call)?;
            if method.attr.as_str() == "setdefault" {
                let Some((owner, args)) = call.arguments.args.split_first() else {
                    return Err(error(
                        self.source,
                        call,
                        "unbound dict.setdefault requires a dictionary",
                    ));
                };
                let receiver = self.expr(owner)?;
                return self.dict_setdefault(call, receiver, args).map(Some);
            }
            let [owner] = call.arguments.args.as_ref() else {
                return Err(error(
                    self.source,
                    call,
                    "unbound clear requires one receiver",
                ));
            };
            let receiver = self.expr(owner)?;
            if self.unshadowed_builtin(&method.value, "list") {
                let receiver = self.json_mutation_receiver(receiver, owner)?;
                if self.types.element(receiver.ty).is_none() {
                    return Err(error(self.source, owner, "list.clear requires a list"));
                }
                return Ok(Some(Expr {
                    ty: Type::None,
                    kind: ExprKind::Builtin(Builtin::ListClear, vec![receiver]),
                }));
            }
            if self.types.mapping(receiver.ty).is_none() {
                return Err(error(
                    self.source,
                    owner,
                    "dict.clear requires a dictionary",
                ));
            }
            return Ok(Some(Expr {
                ty: Type::None,
                kind: ExprKind::Builtin(Builtin::DictClear, vec![receiver]),
            }));
        }
        if let Some(value) = self.construct_receiver_type(call)? {
            return Ok(Some(value));
        }
        if let Some(copy) = self.dataclass_copy(call)? {
            return Ok(Some(copy));
        }
        match binding {
            Some(Binding::Intrinsic(Intrinsic::Partial)) => return self.partial(call).map(Some),
            Some(Binding::Intrinsic(Intrinsic::LoggingShutdown)) => {
                return self.logging_shutdown(call).map(Some);
            }
            Some(Binding::Intrinsic(Intrinsic::FileConfig)) if calls::has_unpacking(call) => {
                return self.logging_file_config(call).map(Some);
            }
            _ => {}
        }
        if calls::starred(call) {
            match binding {
                Some(Binding::Intrinsic(Intrinsic::Credential(name))) => {
                    return self.credential_call(call, name).map(Some);
                }
                Some(Binding::Intrinsic(Intrinsic::Fd(
                    op @ (ir::FdOperation::Pipe2
                    | ir::FdOperation::TcGetPgrp
                    | ir::FdOperation::TcSetPgrp
                    | ir::FdOperation::Read
                    | ir::FdOperation::Write
                    | ir::FdOperation::CopyFileRange),
                ))) => {
                    return self.fd_call(call, op).map(Some);
                }
                _ => {}
            }
            if let Some(Binding::Definition(definition)) = binding
                && let Some(signature) = self.functions.get(&definition)
            {
                return self.source_call(call, signature, None, 0).map(Some);
            }
            if let ast::Expr::Attribute(method) = &*call.func
                && binding.is_none()
            {
                if let Some(class) = self.class_reference(&method.value) {
                    return self.class_method_call(call, method, class, None).map(Some);
                }
                let object = match receiver.take() {
                    Some(value) => value,
                    None => self.expr(&method.value)?,
                };
                if object.ty == Type::PythonObject {
                    return self.call_object_method(call, method, object).map(Some);
                }
                if let Type::Class(class)
                | Type::IntEnum(class)
                | Type::StrEnum(class)
                | Type::Enum(class) = object.ty
                    && self.classes.methods[class].contains_key(method.attr.as_str())
                {
                    return self
                        .class_method_call(call, method, class, Some(object))
                        .map(Some);
                }
            } else if binding.is_none() {
                let callable = self.expr(&call.func)?;
                if callable.ty == Type::PythonObject {
                    return self.invoke(call, callable).map(Some);
                }
            }
            return Err(error(
                self.source,
                call,
                "argument unpacking requires a source-defined function or method",
            ));
        }
        match binding {
            Some(Binding::Intrinsic(Intrinsic::CachePath { reverse })) => {
                return self.cache_path_call(call, reverse).map(Some);
            }
            Some(Binding::Intrinsic(Intrinsic::ModuleSpec)) => {
                return self.module_spec(call).map(Some);
            }
            Some(Binding::Intrinsic(Intrinsic::SimpleNamespace)) => {
                return self.simple_namespace(call).map(Some);
            }
            _ => {}
        }
        if calls::unpacked_keywords(call)
            && !matches!(binding, Some(Binding::Definition(id))
                if self.functions.get(&id).is_some_and(|s| calls::rest_keywords(call, &s.params).1.is_some() || calls::named_mapping(call, &s.params).is_some()))
        {
            return Err(error(self.source, call, calls::UNSUPPORTED_UNPACKING));
        }
        if matches!(&*call.func, ast::Expr::Name(name) if name.id == "dict" && !self.names.contains_key(name.id.as_str()))
            && binding.is_none()
            && call.arguments.args.is_empty()
            && !call.arguments.keywords.is_empty()
        {
            return self.dict_constructor(call, None).map(Some);
        }
        if self.unshadowed_builtin(&call.func, "frozenset")
            && let [input] = call.arguments.args.as_ref()
            && call.arguments.keywords.is_empty()
            && (pipelines::is_pipeline_expression(self, input)
                || matches!(input, ast::Expr::Call(producer) if self.unshadowed_builtin(&producer.func, "range")))
        {
            let iterable = self.expansion_input(input, None)?;
            let source = self.prepare_iteration(iterable, input, false)?;
            let set = self.collect_set(source, input)?;
            let element = self
                .types
                .set_element(set.ty)
                .expect("a collected set has a set type");
            return Ok(Some(Self::frozen(set, self.types.frozen_set(element))));
        }
        if self.unshadowed_builtin(&call.func, "set")
            && let [input] = call.arguments.args.as_ref()
            && call.arguments.keywords.is_empty()
        {
            if pipelines::is_pipeline_expression(self, input)
                || matches!(input, ast::Expr::Call(producer) if self.unshadowed_builtin(&producer.func, "range"))
            {
                let iterable = self.expansion_input(input, None)?;
                let source = self.prepare_iteration(iterable, input, false)?;
                return self.collect_set(source, input).map(Some);
            }
            let (source, key) = self.union_operand(input)?;
            if let Some(element) = self.types.cursor_element(source.ty) {
                let cursor = self.prepare_cursor(source, element);
                return self.collect_set(cursor, input).map(Some);
            }
            if let Some(element) = self.types.generator_element(source.ty) {
                let generator = self.prepare_generator(source, element);
                return self.collect_set(generator, input).map(Some);
            }
            if let Some(key) = key.or_else(|| {
                let (key, _) = self.types.mapping(source.ty)?;
                self.graph.has_object_constructor_fallback.set(true);
                Some(key)
            }) {
                return Ok(Some(Expr {
                    ty: self.types.set(key),
                    kind: ExprKind::Builtin(Builtin::KeySet, vec![source]),
                }));
            }
            if matches!(
                source.ty,
                Type::ListInt | Type::List(_) | Type::VarTuple(_) | Type::Str | Type::Bytes
            ) || self
                .types
                .homogeneous_tuple_element(source.ty)
                .is_some_and(|ty| self.types.hashable_key(ty))
            {
                self.graph.has_object_constructor_fallback.set(true);
                return (self
                    .prepare_container(source, false, input, false)
                    .and_then(|items| self.collect_set(items, input))
                    .map_err(|_| self.object_builtin_error("set", call)))
                .map(Some);
            }
            return Err(self.object_builtin_error("set", call));
        }
        if let Some(cached) = self.local_cached_value(&call.func) {
            return self.invoke(call, cached).map(Some);
        }
        if let Some(binding) = self.local_function_binding(&call.func) {
            if binding.overload_stub {
                let callable = self.local(
                    binding
                        .value_slot
                        .expect("an overloaded definition has a stub object"),
                );
                return self.invoke(call, callable).map(Some);
            }
            if let Some(slot) = binding.value_slot
                && self.types.dispatcher(self.locals[slot]).is_some()
            {
                return self.invoke(call, self.local(slot)).map(Some);
            }
            if let Some(definition) = binding.generic.clone() {
                return self.call_generic_awaitable(call, &definition).map(Some);
            }
            let function = binding.target(self.source, &*call.func)?.clone();
            return self.call_local_function(call, &function).map(Some);
        }
        if let ast::Expr::Attribute(method) = &*call.func
            && method.attr.as_str() == "keys"
            && let ast::Expr::Call(load) = &*method.value
            && self.resolve(&load.func) == Some(Binding::Intrinsic(Intrinsic::TomllibLoad))
        {
            self.reject_builtin_keywords(call)?;
            self.reject_builtin_keywords(load)?;
            let [stream] = load.arguments.args.as_ref() else {
                return Err(error(
                    self.source,
                    load,
                    "tomllib.load requires one binary stream",
                ));
            };
            if !call.arguments.args.is_empty() {
                return Err(error(self.source, call, "keys() takes no arguments"));
            }
            let stream = self.expr_expected(stream, Type::BinaryIO)?;
            let bytes = Expr {
                ty: Type::Bytes,
                kind: ExprKind::Builtin(Builtin::BinaryRead, vec![stream]),
            };
            let text = Expr {
                ty: Type::Str,
                kind: ExprKind::Builtin(Builtin::Decode, vec![bytes]),
            };
            return Ok(Some(Expr {
                ty: Type::StringKeys,
                kind: ExprKind::Builtin(Builtin::TomlKeys, vec![text]),
            }));
        }
        if let ast::Expr::Subscript(s) = &*call.func
            && self.resolve(&s.value) == Some(Binding::Intrinsic(Intrinsic::Deque))
        {
            let ty = annotation(
                &s.slice,
                self.graph,
                self.module,
                self.classes.declarations,
                self.types,
            )?;
            return self.deque_new(call, Some(ty)).map(Some);
        }
        if let ast::Expr::Subscript(s) = &*call.func
            && self.resolve(&s.value) == Some(Binding::Intrinsic(Intrinsic::Counter))
        {
            let ty = annotation(
                &s.slice,
                self.graph,
                self.module,
                self.classes.declarations,
                self.types,
            )?;
            return self.counter(call, None, Some(ty)).map(Some);
        }
        Ok(None)
    }

    /// Calls of intrinsic bindings in [`Self::call_with_key_view`].
    fn call_with_intrinsic(
        &mut self,
        call: &ast::ExprCall,
        binding: Option<Binding>,
    ) -> Result<Option<Expr>, String> {
        match binding {
            Some(Binding::Intrinsic(Intrinsic::ForwardRef)) => {
                return self.forward_ref(call).map(Some);
            }
            binding if typing::is_dummy(self.graph, binding) => {
                return self.invoke(call, typing::dummy()).map(Some);
            }
            Some(Binding::Intrinsic(
                op @ (Intrinsic::Overload | Intrinsic::GetOverloads | Intrinsic::ClearOverloads),
            )) => return self.typing_overload(call, op).map(Some),
            Some(Binding::Intrinsic(Intrinsic::GetAnnotations)) => {
                return self.get_annotations(call).map(Some);
            }
            Some(Binding::Intrinsic(Intrinsic::AnnotationTypeRepr)) => {
                return self.annotation_type_repr(call).map(Some);
            }
            Some(Binding::Intrinsic(
                kind @ (Intrinsic::RunLoop
                | Intrinsic::NewLoop
                | Intrinsic::SetLoop
                | Intrinsic::EnsureTask
                | Intrinsic::TaskGroup
                | Intrinsic::Semaphore),
            )) => {
                return self.async_builtin(kind, call).map(Some);
            }
            Some(Binding::Intrinsic(
                Intrinsic::Declaration(symbol) | Intrinsic::RuntimeImport(symbol),
            )) => {
                return Err(error(
                    self.source,
                    call,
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
                let [value] = call.arguments.args.as_ref() else {
                    return Err(error(
                        self.source,
                        call,
                        "NewType constructors take one positional value",
                    ));
                };
                return self.typed_expr(value).map(Some);
            }
            Some(Binding::Intrinsic(Intrinsic::Placeholder(kind))) => {
                return self
                    .placeholder_call(call, partials::singleton(kind), kind)
                    .map(Some);
            }
            Some(Binding::Intrinsic(Intrinsic::SingleDispatch)) => {
                return self.single_dispatch(call).map(Some);
            }
            Some(Binding::Intrinsic(Intrinsic::Reduce)) => return self.reduce_call(call).map(Some),
            Some(Binding::Intrinsic(Intrinsic::UpdateWrapper)) => {
                return self.update_wrapper(call).map(Some);
            }
            Some(Binding::Intrinsic(Intrinsic::CmpToKey)) => {
                return self.cmp_to_key(call).map(Some);
            }
            Some(Binding::Intrinsic(Intrinsic::Cast)) => {
                self.reject_builtin_keywords(call)?;
                if let [target, value] = call.arguments.args.as_ref()
                    && (matches!(
                        self.resolve(target),
                        Some(Binding::Intrinsic(Intrinsic::BytesIo | Intrinsic::StringIo))
                    ) || target.as_name_expr().is_some_and(|name| {
                        annotations::is_builtin_type(name.id.as_str())
                            && self.unshadowed_builtin(target, name.id.as_str())
                    }))
                {
                    // Python cast() returns its operand, including on a wrong assertion.
                    return self.typed_expr(value).map(Some);
                }
                let [ast::Expr::StringLiteral(target), value] = call.arguments.args.as_ref() else {
                    return Err(error(
                        self.source,
                        call,
                        "typing.cast requires a quoted type and a value",
                    ));
                };
                // cast returns its second argument verbatim. The quoted type is a
                // runtime string constant; it does not check or change the value.
                check_string(target, self.source)?;
                return self.typed_expr(value).map(Some);
            }
            Some(Binding::Intrinsic(Intrinsic::WeakProxy)) => {
                return self.weak_proxy(call).map(Some);
            }
            Some(Binding::Intrinsic(Intrinsic::UnicodeProperty(property))) => {
                return self.unicode_character_property(call, property).map(Some);
            }
            Some(Binding::Intrinsic(Intrinsic::UnicodeCombining)) => {
                return self.unicode_combining(call).map(Some);
            }
            Some(Binding::Intrinsic(Intrinsic::UnicodeNormalize { check })) => {
                return self.unicode_normalize(call, check).map(Some);
            }
            Some(Binding::Intrinsic(Intrinsic::CodecLookup)) => {
                return self.codec_lookup(call).map(Some);
            }
            Some(Binding::Intrinsic(Intrinsic::SocketControlSize { padded })) => {
                let params = [ParameterKind::PositionalOnly.parameter("length", Type::Int, None)];
                let args = self.arguments(call, &params, None)?;
                return Ok(Some(self.ordered_builtin(
                    Builtin::Socket(ir::SocketOp::ControlSize { padded }),
                    Type::Int,
                    args,
                )));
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
                return Ok(Some(self.ordered_builtin(
                    Builtin::Socket(ir::SocketOp::GetFqdn),
                    Type::Str,
                    args,
                )));
            }
            Some(Binding::Intrinsic(Intrinsic::Socket)) => {
                return self.socket_constructor(call).map(Some);
            }
            Some(Binding::Intrinsic(Intrinsic::ThreadClass)) => {
                return self.thread_constructor(call).map(Some);
            }
            Some(Binding::Intrinsic(Intrinsic::ThreadPoolClass)) => {
                return self.pool_constructor(call).map(Some);
            }
            Some(Binding::Intrinsic(Intrinsic::ThreadLockClass { reentrant })) => {
                return self.lock_constructor(call, reentrant).map(Some);
            }
            Some(Binding::Intrinsic(
                intrinsic @ (Intrinsic::ThreadCurrent
                | Intrinsic::ThreadGetIdent
                | Intrinsic::ThreadActiveCount),
            )) => return self.thread_function(call, intrinsic).map(Some),
            Some(Binding::Intrinsic(Intrinsic::CodecGetWriter)) => {
                return self.codec_getwriter(call).map(Some);
            }
            Some(Binding::Intrinsic(
                op @ (Intrinsic::Sha1
                | Intrinsic::Sha256
                | Intrinsic::NamedHash(_)
                | Intrinsic::HashNew),
            )) => {
                return self.hash_constructor(call, op).map(Some);
            }
            Some(Binding::Intrinsic(Intrinsic::HashFileDigest)) => {
                return self.hash_file_digest(call).map(Some);
            }
            Some(Binding::Intrinsic(Intrinsic::HmacCompareDigest)) => {
                return self.hmac_compare_digest(call).map(Some);
            }
            Some(Binding::Intrinsic(Intrinsic::StringIo)) => return self.string_io(call).map(Some),
            Some(Binding::Intrinsic(Intrinsic::ContextVar)) => {
                return self.context_constructor(call, None).map(Some);
            }
            Some(Binding::Intrinsic(kind @ (Intrinsic::Context | Intrinsic::CopyContext))) => {
                if !call.arguments.args.is_empty() || !call.arguments.keywords.is_empty() {
                    return Err(error(
                        self.source,
                        call,
                        "Context() and copy_context() take no arguments",
                    ));
                }
                return Ok(Some(contextvars::op(
                    if kind == Intrinsic::Context {
                        ir::ContextOperation::New
                    } else {
                        ir::ContextOperation::CopyCurrent
                    },
                    Type::Context,
                    vec![],
                )));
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
                return Ok(Some(self.ordered_builtin(
                    Builtin::BytesIo,
                    Type::BytesIO,
                    args,
                )));
            }
            Some(Binding::Intrinsic(Intrinsic::ZipFile)) => {
                return self.zipfile_constructor(call).map(Some);
            }
            Some(Binding::Intrinsic(Intrinsic::ZipImportIndex)) => {
                let args = self.arguments(call, &[parameter("path", Type::Str, None)], None)?;
                return Ok(Some(self.ordered_builtin(
                    Builtin::ZipImportIndex,
                    Type::ZipFile,
                    args,
                )));
            }
            Some(Binding::Intrinsic(Intrinsic::Deque)) => {
                return self.deque_new(call, None).map(Some);
            }
            Some(Binding::Intrinsic(Intrinsic::NominalClass("array.array"))) => {
                return self.array_new(call).map(Some);
            }
            Some(Binding::Intrinsic(Intrinsic::Counter)) => {
                return self.counter(call, None, None).map(Some);
            }
            Some(Binding::Intrinsic(Intrinsic::ChainMap)) => {
                return self.chainmap(call, None).map(Some);
            }
            Some(Binding::Intrinsic(Intrinsic::CountElements)) => {
                return self.count_elements(call).map(Some);
            }
            Some(Binding::Intrinsic(
                Intrinsic::TracebackFormatter(name) | Intrinsic::ObjectOnlyExport(name),
            )) => {
                return Err(self.object_export_error(name, call));
            }
            Some(Binding::Intrinsic(
                Intrinsic::StandardEnum | Intrinsic::IntEnum | Intrinsic::StrEnum,
            )) if call.arguments.args.len() >= 2
                || call
                    .arguments
                    .keywords
                    .iter()
                    .any(|kw| kw.arg.as_deref() == Some("names")) =>
            {
                return Err(self.scoped_builtin_error("enum.Enum", call));
            }
            Some(Binding::Intrinsic(Intrinsic::BuiltinsHex)) => {
                return Err(self.scoped_builtin_error("builtins.hex", call));
            }
            Some(Binding::Intrinsic(Intrinsic::CachedProperty)) => {
                return Err(self.object_runtime_export("functools.cached_property", call));
            }
            Some(Binding::Intrinsic(Intrinsic::ScopedObjectExport("pkgutil.get_data"))) => {
                let params = [
                    parameter("package", Type::Str, None),
                    parameter("resource", Type::Str, None),
                ];
                let args = self.arguments(call, &params, None)?;
                let value = Expr {
                    ty: self.types.optional(Type::Bytes),
                    kind: ExprKind::Builtin(
                        Builtin::ObjectCall(
                            ir::ObjectCall::PkgutilGetData,
                            self.module,
                            call.range(),
                        ),
                        args.values,
                    ),
                };
                if self.namespace.is_none() {
                    let target = if let Some(field) = call.func.as_attribute_expr()
                        && let Some(module) = field.value.as_name_expr()
                        && !self.names.contains_key(module.id.as_str())
                        && !ruff_python_stdlib::identifiers::is_mangled_private(module.id.as_str())
                    {
                        self.graph.modules[self.module]
                            .registered_values(&self.graph.session)
                            .operands(self.source, self.graph.python_optimization())
                            .imported_call(
                                module,
                                call,
                                self.graph.session.operand_types(self.module),
                            )
                    } else {
                        self.placed_call_name(call).map(|name| {
                            FixedAttribute::bound_call(
                                call,
                                registered::values::located_name(name),
                                None,
                            )
                        })
                    };
                    if let (Some(target), Some(sites)) = (target, &mut self.fixed_sites)
                        && let Some(written) = value.named_call_arguments()
                        && sites.has_written_arguments(call, written)
                    {
                        sites.written_call(call, &value, || Some(target));
                    }
                }
                return Ok(Some(value));
            }
            Some(Binding::Intrinsic(Intrinsic::ScopedObjectExport(
                name @ ("bisect.bisect_left" | "bisect.bisect_right"),
            ))) => {
                if let Some(searched) = self.array_bisect(name, call)? {
                    return Ok(Some(searched));
                }
                let bounded = call.arguments.args.len() > 2
                    || call.arguments.keywords.iter().any(|keyword| {
                        keyword
                            .arg
                            .as_ref()
                            .is_some_and(|name| matches!(name.as_str(), "lo" | "hi"))
                    });
                let key_none = call.arguments.keywords.iter().any(|keyword| {
                    keyword
                        .arg
                        .as_ref()
                        .is_some_and(|name| name.as_str() == "key")
                        && matches!(&keyword.value, ast::Expr::NoneLiteral(_))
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
                        if index == 3 && matches!(source, ast::Expr::NoneLiteral(_)) {
                            return Ok(Expr::integer(-1));
                        }
                        if key_none && index == params.len() - 1 {
                            return if matches!(source, ast::Expr::NoneLiteral(_)) {
                                Ok(Expr::none())
                            } else {
                                Err(checker.object_runtime_export(name, source))
                            };
                        }
                        let value = checker.expr(source)?;
                        if index == 0 {
                            if value.ty == Type::ListInt {
                                tuple = false;
                            } else if checker.types.var_tuple_element(value.ty) == Some(Type::Int) {
                                tuple = true;
                            } else {
                                return Err(checker.object_runtime_export(name, source));
                            }
                        } else if value.ty != params[index].ty {
                            return Err(checker.object_runtime_export(name, source));
                        }
                        Ok(value)
                    })
                    .map_err(|_| self.object_runtime_export(name, call))?;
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
                return Ok(Some(self.ordered_builtin(builtin, Type::Int, args)));
            }
            Some(Binding::Intrinsic(Intrinsic::ScopedObjectExport(
                name @ ("imre._calendar.month_grid"
                | "calendar.monthcalendar"
                | "calendar.firstweekday"
                | "calendar.setfirstweekday"),
            ))) => return self.month_grid_call(name, call).map(Some),
            Some(Binding::Intrinsic(Intrinsic::ScopedObjectExport(
                name @ ("base64.b32encode"
                | "base64.b32hexencode"
                | "base64.b32decode"
                | "base64.b32hexdecode"),
            ))) => return self.base32_codec(call, name).map(Some),
            Some(Binding::Intrinsic(Intrinsic::ScopedObjectExport(
                name @ ("base64.a85encode" | "base64.b85encode" | "base64.z85encode"),
            ))) => return self.base85_encode(call, name).map(Some),
            Some(Binding::Intrinsic(Intrinsic::ScopedObjectExport(
                name @ ("operator.is_" | "operator.is_not"),
            ))) => {
                if let Some((left, op, right)) = self.operator_identity_call(call, name) {
                    return self.identity_comparison(left, right, op, call).map(Some);
                }
                return Err(error(
                    self.source,
                    call,
                    "checked operator identity functions require two positional arguments",
                ));
            }
            Some(Binding::Intrinsic(Intrinsic::ScopedObjectExport(name)))
                if let Some(member) = name.strip_prefix("math.")
                    && let Some(builtin) = stdlib::unary_math_operation(member)
                    && call.arguments.keywords.is_empty()
                    && let [arg] = call.arguments.args.as_ref() =>
            {
                if !self
                    .graph
                    .session
                    .is_stdlib_function(self.module, &call.func, "math", member)
                {
                    return Err(self.scoped_builtin_error(name, call));
                }
                let value = self.expr(arg)?;
                return (stdlib::unary_float_builtin(builtin, value)
                    .ok_or_else(|| self.scoped_builtin_error(name, call)))
                .map(Some);
            }
            Some(Binding::Intrinsic(Intrinsic::OperatorCall)) => {
                let args = &call.arguments;
                if let Some(target) = args.args.first()
                    && !args.args.iter().any(ast::Expr::is_starred_expr)
                    && args.keywords.iter().all(|kw| kw.arg.is_some())
                    && self.graph.session.is_stdlib_function(
                        self.module,
                        &call.func,
                        "_operator",
                        "call",
                    )
                {
                    let mut forwarded = call.clone();
                    *forwarded.func = forwarded.arguments.args.remove(0);
                    // Preserve the ordinary checked binder for an exact named function.
                    if target
                        .as_name_expr()
                        .is_some_and(|name| !self.names.contains_key(name.id.as_str()))
                        && matches!(self.resolve(target), Some(Binding::Definition(id)) if self.functions.contains_key(&id))
                    {
                        return self.call(&forwarded).map(Some);
                    }
                    let value = self.expr(target)?;
                    return self.invoke(&forwarded, value).map(Some);
                }
                return Err(error(
                    self.source,
                    call,
                    "checked operator.call requires a resolved target and explicit arguments",
                ));
            }
            Some(Binding::Intrinsic(Intrinsic::OperatorNot)) => {
                if let [arg] = call.arguments.args.as_ref()
                    && call.arguments.keywords.is_empty()
                    && self.graph.session.is_stdlib_function(
                        self.module,
                        &call.func,
                        "_operator",
                        "not_",
                    )
                {
                    // A function argument is evaluated as a value before its truth is tested.
                    let value = self.expr(arg)?;
                    let truth = self.test_truth(value, arg)?;
                    return Ok(Some(Expr::not(truth)));
                }
                return Err(error(
                    self.source,
                    call,
                    "checked operator.not_ requires a resolved call with one positional argument",
                ));
            }
            Some(Binding::Intrinsic(Intrinsic::MathPerm)) => return self.math_perm(call).map(Some),
            Some(Binding::Intrinsic(Intrinsic::ScopedObjectExport(
                name @ ("math.comb" | "math.factorial"),
            ))) if call.arguments.keywords.is_empty() => {
                let (member, op) = match (name, call.arguments.args.len()) {
                    ("math.comb", 2) => ("comb", Builtin::MathComb),
                    ("math.factorial", 1) => ("factorial", Builtin::MathFactorial),
                    _ => return Err(self.scoped_builtin_error(name, call)),
                };
                if self
                    .graph
                    .session
                    .is_stdlib_function(self.module, &call.func, "math", member)
                {
                    let args = call
                        .arguments
                        .args
                        .iter()
                        .map(|arg| self.expr(arg).map(powers::integer))
                        .collect::<StdResult<Vec<_>, _>>()?;
                    if args.iter().all(|arg| arg.ty == Type::Int) {
                        return Ok(Some(Expr {
                            ty: Type::Int,
                            kind: ExprKind::Builtin(op, args),
                        }));
                    }
                }
                return Err(self.scoped_builtin_error(name, call));
            }
            Some(Binding::Intrinsic(Intrinsic::ScopedObjectExport(name @ "math.log2")))
                if call.arguments.keywords.is_empty()
                    && let [arg] = call.arguments.args.as_ref()
                    && self.graph.session.is_stdlib_function(
                        self.module,
                        &call.func,
                        "math",
                        "log2",
                    ) =>
            {
                let value = self
                    .expr(arg)
                    .map_err(|_| self.scoped_builtin_error(name, call))?;
                if value.ty == Type::Float {
                    return Ok(Some(Expr {
                        ty: Type::Float,
                        kind: ExprKind::Builtin(
                            Builtin::FloatUnary("imre_float_log2"),
                            vec![value],
                        ),
                    }));
                }
                return Err(self.scoped_builtin_error(name, call));
            }
            Some(Binding::Intrinsic(Intrinsic::ScopedObjectExport("math.sumprod"))) => {
                return self.sumprod_call(call).map(Some);
            }
            Some(Binding::Intrinsic(Intrinsic::ScopedObjectExport(name @ "math.prod"))) => {
                return (self
                    .integer_product(call)
                    .map_err(|_| self.scoped_builtin_error(name, call)))
                .map(Some);
            }
            Some(Binding::Intrinsic(Intrinsic::ScopedObjectExport("_signal.pause"))) => {
                if call.arguments.is_empty() {
                    return Ok(Some(Expr {
                        ty: Type::None,
                        kind: ExprKind::Builtin(Builtin::SignalPause, vec![]),
                    }));
                }
                calls::reject_unpacking(call, self.source)?;
                let message = if call.arguments.keywords.is_empty() {
                    format!(
                        "_signal.pause() takes no arguments ({} given)",
                        call.arguments.args.len()
                    )
                } else {
                    "_signal.pause() takes no keyword arguments".to_owned()
                };
                return self
                    .positional_argument_error(call, &[], Type::None, unpacking::string(message))
                    .map(Some);
            }
            Some(Binding::Intrinsic(Intrinsic::ScopedObjectExport("struct._clearcache"))) => {
                if let ast::Expr::Attribute(attr) = call.func.as_ref()
                    && self
                        .graph
                        .session
                        .is_stdlib_module(self.module, &attr.value, "struct")
                {
                    self.graph
                        .checked_builtin_attribute(self.module, attr.range());
                }
                if call.arguments.is_empty() {
                    // Checked struct operations have no shared format cache.
                    return Ok(Some(Expr::none()));
                }
                calls::reject_unpacking(call, self.source)?;
                let message = if call.arguments.keywords.is_empty() {
                    format!(
                        "_struct._clearcache() takes no arguments ({} given)",
                        call.arguments.args.len()
                    )
                } else {
                    "_struct._clearcache() takes no keyword arguments".to_owned()
                };
                let values = call
                    .arguments
                    .args
                    .iter()
                    .chain(call.arguments.keywords.iter().map(|keyword| &keyword.value))
                    .map(|value| self.expr(value))
                    .collect::<StdResult<_, _>>()?;
                return Ok(Some(calls::type_error(Type::None, values, message)));
            }
            Some(Binding::Intrinsic(Intrinsic::ScopedObjectExport(name))) => {
                return Err(self.scoped_builtin_error(name, call));
            }
            Some(Binding::Intrinsic(Intrinsic::ObjectRuntimeExport(name @ "math.copysign")))
                if call.arguments.keywords.is_empty()
                    && let [x, y] = call.arguments.args.as_ref()
                    && self.graph.session.is_stdlib_function(
                        self.module,
                        &call.func,
                        "math",
                        "copysign",
                    ) =>
            {
                let x = self
                    .expr(x)
                    .map_err(|_| self.object_runtime_export(name, call))?;
                let y = self
                    .expr(y)
                    .map_err(|_| self.object_runtime_export(name, call))?;
                if x.ty == Type::Float && y.ty == Type::Float {
                    return Ok(Some(Expr {
                        ty: Type::Float,
                        kind: ExprKind::Builtin(Builtin::FloatCopySign, vec![x, y]),
                    }));
                }
                return Err(self.object_runtime_export(name, call));
            }
            Some(Binding::Intrinsic(Intrinsic::ObjectRuntimeExport("posix.getpid")))
                if call.arguments.is_empty()
                    && self.graph.session.is_stdlib_function(
                        self.module,
                        &call.func,
                        "os",
                        "getpid",
                    ) =>
            {
                return Ok(Some(Expr {
                    ty: Type::Int,
                    kind: ExprKind::Builtin(Builtin::process(ir::ProcessOperation::GetPid), vec![]),
                }));
            }
            Some(Binding::Intrinsic(Intrinsic::ObjectRuntimeExport("itertools.accumulate")))
                if self.is_accumulate(call, binding) =>
            {
                let args = self.accumulate_args(call)?;
                if args.function.ty != Type::None
                    || !matches!(
                        args.source.ty,
                        Type::ListInt | Type::List(_) | Type::Tuple(_) | Type::VarTuple(_)
                    )
                {
                    return Err(self.object_runtime_export("itertools.accumulate", call));
                }
                let mut operands = vec![args.source];
                operands.extend(args.initial);
                return Ok(Some(args.scope.finish(Expr {
                    ty: self.types.cursor(args.element),
                    kind: ExprKind::Builtin(Builtin::AccumulateCursor, operands),
                })));
            }
            Some(Binding::Intrinsic(Intrinsic::ObjectRuntimeExport(name))) => {
                return Err(self.object_runtime_export(name, call));
            }
            Some(Binding::Intrinsic(Intrinsic::RegisteredImport(name))) => {
                return Err(self.object_runtime_export(name, call));
            }
            Some(Binding::Intrinsic(Intrinsic::AttrGetter)) => {
                return Err(self.runtime_attrgetter(call));
            }
            Some(Binding::Intrinsic(Intrinsic::LengthHint)) => {
                return self.cursor_length_hint(call).map(Some);
            }
            Some(Binding::Intrinsic(Intrinsic::ShallowCopy)) => {
                return self.shallow_copy(call).map(Some);
            }
            Some(Binding::Intrinsic(Intrinsic::DeepCopy)) => return self.deep_copy(call).map(Some),
            Some(Binding::Intrinsic(Intrinsic::Combinatorial(op))) => {
                return self.combinatorial_cursor(call, op).map(Some);
            }
            Some(Binding::Intrinsic(Intrinsic::Repeat)) => {
                return self.repeat_cursor(call).map(Some);
            }
            Some(Binding::Intrinsic(Intrinsic::Tee)) => return self.tee_cursor(call).map(Some),
            Some(Binding::Intrinsic(Intrinsic::Count)) => return self.count_cursor(call).map(Some),
            Some(Binding::Intrinsic(Intrinsic::Islice | Intrinsic::Cycle)) => {
                return self.source_adapter(call).map(Some);
            }
            Some(Binding::Intrinsic(Intrinsic::GroupBy)) => {
                return Err(error(
                    self.source,
                    call,
                    "groupby requires direct for iteration with an immediate list(group)",
                ));
            }
            Some(Binding::Intrinsic(Intrinsic::GetEnv)) => {
                // An ordinary POSIX environment can contain surrogate-escaped text
                // and getenv returns its default by identity, regardless of its type.
                if cfg!(unix) && self.graph.command_startup.is_some() {
                    return Err(self.scoped_builtin_error("os.getenv", call));
                }
                return self.environ_get(call).map(Some);
            }
            Some(Binding::Intrinsic(Intrinsic::Strerror)) => {
                self.reject_builtin_keywords(call)?;
                let [code] = call.arguments.args.as_ref() else {
                    return Err(error(self.source, call, "os.strerror requires one integer"));
                };
                return Ok(Some(Expr {
                    ty: Type::Str,
                    kind: ExprKind::Builtin(
                        Builtin::process(ir::ProcessOperation::Strerror),
                        vec![self.expr_expected(code, Type::Int)?],
                    ),
                }));
            }
            Some(Binding::Intrinsic(Intrinsic::Readiness(op))) => {
                return self.readiness_call(call, op).map(Some);
            }
            Some(Binding::Intrinsic(Intrinsic::Fd(op))) => return self.fd_call(call, op).map(Some),
            Some(Binding::Intrinsic(Intrinsic::Credential(name))) => {
                return self.credential_call(call, name).map(Some);
            }
            Some(Binding::Intrinsic(Intrinsic::Chdir)) => {
                // The boxed provider performs path and fd conversion. Check the operands
                // here and keep checking subsequent expressions with its known None result.
                for arg in &call.arguments.args {
                    self.evaluated_argument(if let ast::Expr::Starred(star) = arg {
                        &star.value
                    } else {
                        arg
                    })?;
                }
                for keyword in &call.arguments.keywords {
                    self.evaluated_argument(&keyword.value)?;
                }
                let error = self.scoped_builtin_error("posix.chdir", call);
                self.defer_object_error(&error);
                return Ok(Some(Expr::none()));
            }
            Some(Binding::Intrinsic(Intrinsic::GetCwd { bytes })) => {
                self.arguments(call, &[], None)?;
                let op = ir::ProcessOperation::GetCwd { bytes };
                return Ok(Some(Expr {
                    ty: if bytes { Type::Bytes } else { Type::Str },
                    kind: ExprKind::Builtin(Builtin::process(op), vec![]),
                }));
            }
            Some(Binding::Intrinsic(Intrinsic::Popen)) => return self.popen(call, None).map(Some),
            Some(Binding::Intrinsic(Intrinsic::PopenCleanup)) => {
                self.arguments(call, &[], None)?;
                return Ok(Some(Expr {
                    ty: Type::None,
                    kind: ExprKind::Builtin(
                        Builtin::process(ir::ProcessOperation::PopenCleanup),
                        vec![],
                    ),
                }));
            }
            Some(Binding::Intrinsic(Intrinsic::SubprocessCall)) => {
                return self.popen(call, Some(false)).map(Some);
            }
            Some(Binding::Intrinsic(Intrinsic::SubprocessCheckCall)) => {
                return self.popen(call, Some(true)).map(Some);
            }
            Some(Binding::Intrinsic(Intrinsic::SubprocessList2Cmdline)) => {
                return self.subprocess_list2cmdline(call).map(Some);
            }
            Some(Binding::Intrinsic(Intrinsic::Random(op))) => {
                return self.random_call(op, call).map(Some);
            }
            Some(Binding::Intrinsic(Intrinsic::RandomChoice { secure })) => {
                return self.random_choice(call, secure).map(Some);
            }
            Some(Binding::Intrinsic(Intrinsic::Which)) => return self.shutil_which(call).map(Some),
            Some(Binding::Intrinsic(Intrinsic::RmTree)) => {
                return self.shutil_rmtree(call).map(Some);
            }
            Some(Binding::Intrinsic(Intrinsic::CopyTree)) => {
                return self.shutil_copytree(call).map(Some);
            }
            Some(Binding::Intrinsic(Intrinsic::Move)) => {
                return self.shutil_move(call, false).map(Some);
            }
            Some(Binding::Intrinsic(Intrinsic::DestInSrc)) => {
                return self.shutil_move(call, true).map(Some);
            }
            Some(Binding::Intrinsic(Intrinsic::IgnorePatterns)) => {
                return self.shutil_ignore_patterns(call).map(Some);
            }
            Some(Binding::Intrinsic(Intrinsic::Copy(op))) => {
                return self.shutil_copy(op, call).map(Some);
            }
            Some(Binding::Intrinsic(
                symbol @ (Intrinsic::FsPath
                | Intrinsic::FsDecode
                | Intrinsic::FsEncode
                | Intrinsic::PosixNormcase),
            )) => {
                return self.public_fspath(call, symbol).map(Some);
            }
            Some(Binding::Intrinsic(Intrinsic::LogFormatter)) => {
                return self.log_formatter(call).map(Some);
            }
            Some(Binding::Intrinsic(Intrinsic::TracebackPrintExc)) => {
                if !call.arguments.args.is_empty() || !call.arguments.keywords.is_empty() {
                    return Err(self.object_export_error("traceback.print_exc", call));
                }
                let args = self.arguments(call, &[], None)?;
                return Ok(Some(self.ordered_builtin(
                    Builtin::Logging(ir::LogOperation::PrintActiveException),
                    Type::None,
                    args,
                )));
            }
            Some(Binding::Intrinsic(Intrinsic::HandlerLock)) => {
                let args = self.arguments(call, &[], None)?;
                return Ok(Some(self.ordered_builtin(
                    Builtin::Logging(ir::LogOperation::LockNew),
                    Type::HandlerLock,
                    args,
                )));
            }
            Some(Binding::Intrinsic(
                op @ (Intrinsic::HandlerRename
                | Intrinsic::HandlerLookup
                | Intrinsic::HandlerNames
                | Intrinsic::FileEncodingUsesUtf8
                | Intrinsic::HandlerFallback
                | Intrinsic::PrintActiveException),
            )) => {
                return self.handler_operation(op, call).map(Some);
            }
            Some(Binding::Intrinsic(Intrinsic::MakeLogRecord)) => {
                return self.make_log_record(call).map(Some);
            }
            Some(Binding::Intrinsic(Intrinsic::LogRecord)) => {
                return self.log_record(call).map(Some);
            }
            Some(Binding::Intrinsic(Intrinsic::GetLogger)) => {
                return self.get_logger(call).map(Some);
            }
            Some(Binding::Intrinsic(Intrinsic::Logger)) => return self.new_logger(call).map(Some),
            Some(Binding::Intrinsic(Intrinsic::LogManager)) => {
                return self.new_log_manager(call).map(Some);
            }
            Some(Binding::Intrinsic(
                symbol @ (Intrinsic::AddLevelName
                | Intrinsic::GetLevelName
                | Intrinsic::LoggingDisable
                | Intrinsic::LevelNamesMapping),
            )) => return self.logging_levels(symbol, call).map(Some),
            Some(Binding::Intrinsic(Intrinsic::TimedFileHandler)) => {
                return self.timed_handler(call).map(Some);
            }
            Some(Binding::Intrinsic(Intrinsic::ClockTime)) => {
                return self.clock_time(call).map(Some);
            }
            Some(Binding::Intrinsic(Intrinsic::Calendar(kind))) => {
                return self.calendar_constructor(kind, call).map(Some);
            }
            Some(Binding::Intrinsic(
                which @ (Intrinsic::EmailParseDate
                | Intrinsic::EmailFormatDateTime
                | Intrinsic::EmailFormatDate),
            )) => {
                return self.email_date(which, call).map(Some);
            }
            Some(Binding::Intrinsic(Intrinsic::BasicConfig)) => {
                return self.configure_logging(call).map(Some);
            }
            Some(Binding::Intrinsic(Intrinsic::DictConfig)) => {
                return self.logging_dictionary_config(call).map(Some);
            }
            Some(Binding::Intrinsic(Intrinsic::FileConfig)) => {
                return self.logging_file_config(call).map(Some);
            }
            Some(Binding::Intrinsic(Intrinsic::LogEmit(level))) => {
                return self.root_log(level, call).map(Some);
            }
            Some(Binding::Intrinsic(Intrinsic::Linecache(op)))
                if op != ir::LinecacheOperation::Cache =>
            {
                return self.linecache_call(op, call).map(Some);
            }
            Some(Binding::Intrinsic(Intrinsic::InspectIsMethodDescriptor)) => {
                return self.is_method_descriptor(call).map(Some);
            }
            Some(Binding::Intrinsic(Intrinsic::InspectCoroutine { mark })) => {
                return self.inspect_coroutine(call, mark).map(Some);
            }
            Some(Binding::Intrinsic(Intrinsic::InspectGetattrStatic)) => {
                return self.static_attribute(call).map(Some);
            }
            Some(Binding::Intrinsic(Intrinsic::CsvReader)) => {
                return self.csv_reader(call).map(Some);
            }
            Some(Binding::Intrinsic(Intrinsic::FormatterParser)) => {
                return self.format_cursor(call, false).map(Some);
            }
            Some(Binding::Intrinsic(Intrinsic::FormatterFieldNameSplit)) => {
                return self.format_cursor(call, true).map(Some);
            }
            Some(Binding::Intrinsic(Intrinsic::RegexCompile)) => {
                return self.compile_regex(call).map(Some);
            }
            Some(Binding::Intrinsic(Intrinsic::WarningFilter { simple })) => {
                return self.warning_filter(call, simple).map(Some);
            }
            Some(Binding::Intrinsic(Intrinsic::WarningDisplay { show })) => {
                return self.warning_display(call, show).map(Some);
            }
            Some(Binding::Intrinsic(Intrinsic::WarningReset)) => {
                self.arguments(call, &[], None)?;
                return Ok(Some(Expr {
                    ty: Type::None,
                    kind: ExprKind::Builtin(Builtin::WarningReset, vec![]),
                }));
            }
            Some(Binding::Intrinsic(Intrinsic::ClockConverter(utc))) => {
                return self.clock_parts(call, utc).map(Some);
            }
            Some(Binding::Intrinsic(Intrinsic::Mktime)) => return self.mktime(call).map(Some),
            Some(Binding::Intrinsic(Intrinsic::StructTime)) => {
                return self.struct_time_new(call).map(Some);
            }
            Some(Binding::Intrinsic(Intrinsic::MathFmod)) => return self.math_fmod(call).map(Some),
            Some(Binding::Intrinsic(op)) if let Some((name, builtin)) = op.unary_float_math() => {
                self.reject_builtin_keywords(call)?;
                let [arg] = call.arguments.args.as_ref() else {
                    return Err(error(
                        self.source,
                        call,
                        &format!("{name} takes one number"),
                    ));
                };
                let value = self.expr(arg)?;
                return (stdlib::unary_float_builtin(builtin, value).ok_or_else(|| {
                    error(
                        self.source,
                        arg,
                        &format!("{name} requires an integer or float"),
                    )
                }))
                .map(Some);
            }
            Some(Binding::Intrinsic(Intrinsic::TimeSleep)) => {
                self.reject_builtin_keywords(call)?;
                let [arg] = call.arguments.args.as_ref() else {
                    return Err(error(self.source, call, "time.sleep takes one number"));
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
                            arg,
                            "time.sleep requires an integer or float",
                        ));
                    }
                };
                return Ok(Some(Expr {
                    ty: Type::None,
                    kind: ExprKind::Builtin(Builtin::TimeSleep, vec![seconds]),
                }));
            }
            Some(Binding::Intrinsic(Intrinsic::WallTime)) if call.arguments.is_empty() => {
                return Ok(Some(Expr {
                    ty: Type::Float,
                    kind: ExprKind::Builtin(Builtin::WallTime, vec![]),
                }));
            }
            Some(Binding::Intrinsic(Intrinsic::Ndiff)) => {
                return Err(error(
                    self.source,
                    call,
                    "ndiff requires immediate materialization",
                ));
            }
            Some(Binding::Intrinsic(Intrinsic::PatchSet)) => {
                return self.parse_patch(call).map(Some);
            }
            Some(Binding::Intrinsic(Intrinsic::RegexSearch)) => {
                return self.search_regex(call, false).map(Some);
            }
            Some(Binding::Intrinsic(Intrinsic::RegexMatchStart)) => {
                return self.search_regex(call, true).map(Some);
            }
            Some(Binding::Intrinsic(Intrinsic::Fnmatch(operation))) => {
                return self.fnmatch_call(operation, call).map(Some);
            }
            Some(Binding::Intrinsic(Intrinsic::RegexSub)) => return self.sub_regex(call).map(Some),
            Some(Binding::Intrinsic(Intrinsic::RegexRuns { split })) => {
                return self.regex_runs(call, split).map(Some);
            }
            Some(Binding::Intrinsic(
                intrinsic @ (Intrinsic::GetSysconfigPath | Intrinsic::OsPathExists),
            )) => {
                return self.system_path_call(intrinsic, call).map(Some);
            }
            Some(Binding::Intrinsic(Intrinsic::BinasciiUnhexlify(name))) => {
                return self.binascii_unhexlify(call, name).map(Some);
            }
            Some(Binding::Intrinsic(Intrinsic::Adler32)) => return self.adler32(call).map(Some),
            // An exception class is constructed below, like every other category.
            Some(Binding::Intrinsic(Intrinsic::Native(key)))
                if crate::netstd::exception_kind(key).is_none() =>
            {
                return (match key {
                    "urllib.parse.urlparse" => self.url_parse(call),
                    "urllib.parse.urlunparse" => self.url_unparse(call),
                    "urllib.parse.urldefrag" => self.url_defrag(call),
                    "calendar.timegm" => self.calendar_timegm(call),
                    "atexit.register" => self.atexit_register(call),
                    "importlib.resources.files" => self.resource_files(call),
                    "importlib.resources.as_file" => self.resource_context(call),
                    "warnings.warn" => self.warnings_warn(call),
                    "socket.getaddrinfo" => self.socket_getaddrinfo(call),
                    "socket.create_connection" => self.socket_create_connection(call),
                    "socket.getdefaulttimeout" => self.socket_getdefaulttimeout(call),
                    "socket.setdefaulttimeout" => self.socket_setdefaulttimeout(call),
                    _ => self.native_call(call, key),
                })
                .map(Some);
            }
            Some(Binding::Intrinsic(
                op @ (Intrinsic::BinasciiDecode | Intrinsic::BinasciiEncode),
            )) => {
                return self
                    .binascii_base64(call, op == Intrinsic::BinasciiDecode)
                    .map(Some);
            }
            Some(Binding::Intrinsic(op @ (Intrinsic::Base64Encode | Intrinsic::Base64Decode))) => {
                return self
                    .base64_codec(call, op == Intrinsic::Base64Decode)
                    .map(Some);
            }
            Some(Binding::Intrinsic(Intrinsic::UrlsafeB64encode)) => {
                let args = self.arguments(call, &[parameter("s", Type::Bytes, None)], None)?;
                return Ok(Some(self.ordered_builtin(
                    Builtin::UrlsafeB64encode,
                    Type::Bytes,
                    args,
                )));
            }
            Some(Binding::Intrinsic(Intrinsic::UrlJoin)) => return self.url_join(call).map(Some),
            Some(Binding::Intrinsic(Intrinsic::ParseQsl)) => return self.parse_qsl(call).map(Some),
            Some(Binding::Intrinsic(Intrinsic::UrlSplit)) => return self.url_split(call).map(Some),
            Some(Binding::Intrinsic(Intrinsic::UrlUnsplit)) => {
                return self.url_unsplit(call).map(Some);
            }
            Some(Binding::Intrinsic(Intrinsic::UrlEncode)) => {
                return self.url_encode(call).map(Some);
            }
            Some(Binding::Intrinsic(Intrinsic::QuoteFromBytes)) => {
                return self.url_quote_from_bytes(call).map(Some);
            }
            Some(Binding::Intrinsic(
                op @ (Intrinsic::Quote | Intrinsic::QuotePlus | Intrinsic::Unquote),
            )) => {
                return self.url_quoting(call, op).map(Some);
            }
            Some(Binding::Intrinsic(Intrinsic::ShlexSplit)) => {
                return self.shlex_split(call).map(Some);
            }
            Some(Binding::Intrinsic(op @ (Intrinsic::ShlexQuote | Intrinsic::ShlexJoin))) => {
                return self.shlex_call(call, op).map(Some);
            }
            Some(Binding::Intrinsic(Intrinsic::TemporaryFile)) => {
                return self.temporary_file(call).map(Some);
            }
            _ => {}
        }
        Ok(None)
    }

    /// Constructors, standard-library factories and the remaining calls of
    /// [`Self::call_with_key_view`].
    fn call_with_constructor(
        &mut self,
        call: &ast::ExprCall,
        binding: Option<Binding>,
        key_view: Option<&mut bool>,
        receiver: Option<Expr>,
    ) -> Result<Expr, String> {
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
        let attribute = call
            .func
            .as_attribute_expr()
            .map(|attr| (attr, self.resolve(&attr.value)));
        if let Some((attr, base)) = attribute {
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
                match attr.attr.as_str() {
                    "fromisoformat" => return self.datetime_fromisoformat(call),
                    "now" => return self.calendar_now(call),
                    "combine" => return self.calendar_combine(call),
                    _ => {}
                }
            }
            self.calendar_class_attribute(attr, base)?;
        }
        if let Some(class) = self.class_reference_with_binding(&call.func, || binding) {
            let result = self.construct(call, class);
            if result.is_err() && self.native_mock(class) && self.boxed_mock_arguments(call)? {
                return Err(self.object_runtime_export("configured unittest.mock.Mock", call));
            }
            return result;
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
            if !call.arguments.args.is_empty() {
                return Err(error(
                    self.source,
                    call,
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
        if matches!(binding, Some(Binding::Intrinsic(Intrinsic::TomlDecode))) {
            return self.toml_decode(call);
        }
        if let Some(Binding::Intrinsic(
            op @ (Intrinsic::JsonEncode | Intrinsic::JsonDumps | Intrinsic::JsonDump),
        )) = binding
        {
            return self.json_encode(call, op);
        }
        if matches!(binding, Some(Binding::RegisteredClass(_)))
            && call.func.is_name_expr()
            && self.placing_module_call(call)
        {
            let class = self.expr(&call.func)?;
            let value = self.call_with_target(call, class)?;
            return Ok(self.expression_at(call.range(), value));
        }
        if binding.is_some_and(Binding::is_registered_object) {
            self.require_registered_operation(call.func.as_ref())?;
            let target = Expr::unrepresented();
            if self.inference.is_some() {
                return self.invoke(call, target);
            }
            return self.call_with_target(call, target);
        }
        let gzip = binding == Some(Binding::Intrinsic(Intrinsic::GzipOpen));
        let imported_open = binding == Some(Binding::Intrinsic(Intrinsic::BuiltinsOpen))
            && match &*call.func {
                ast::Expr::Name(name) => !self.names.contains_key(name.id.as_str()),
                ast::Expr::Attribute(attr) => attr
                    .value
                    .as_name_expr()
                    .is_some_and(|name| !self.names.contains_key(name.id.as_str())),
                _ => false,
            };
        if gzip || imported_open || self.unshadowed_builtin(&call.func, "open") {
            return self.open(call, gzip);
        }
        if self.unshadowed_builtin(&call.func, "issubclass") {
            let builtin_error = |expr: &ast::Expr| match self.collection_binding(expr) {
                Some(Binding::Intrinsic(_)) => self.exception_category(expr),
                None if let ast::Expr::Name(name) = expr
                    && self.unshadowed_builtin(expr, name.id.as_str()) =>
                {
                    exception_kind(name.id.as_str())
                }
                _ => None,
            };
            if call.arguments.keywords.is_empty()
                && let [child, parent] = call.arguments.args.as_slice()
                && let (Some(child), Some(parent)) = (builtin_error(child), builtin_error(parent))
            {
                return Ok(Expr {
                    ty: Type::Bool,
                    kind: ExprKind::Builtin(Builtin::ExceptionSubclass(child, parent), vec![]),
                });
            }
            if call.arguments.keywords.is_empty()
                && let [child, parent] = call.arguments.args.as_slice()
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
        if self.unshadowed_builtin(&call.func, "isinstance") {
            return self.isinstance(call);
        }
        if self.unshadowed_builtin(&call.func, "issubclass") {
            return self.issubclass(call);
        }
        if let Some(kind) = self.exception_category_with_binding(&call.func, || binding) {
            return self.simple_exception(call, kind);
        }
        if let Some(binding) = binding {
            if binding == Binding::Intrinsic(Intrinsic::BuiltinsPrint) {
                return self.named_builtin_call(call, "print");
            }
            if matches!(
                binding,
                Binding::Value(_) | Binding::ImportedValue(..) | Binding::ConditionalValue
            ) || binding == Binding::Intrinsic(Intrinsic::DefaultDict)
            {
                let callable = self.expr(&call.func)?;
                return self.invoke(call, callable);
            }
            let Binding::Definition(definition) = binding else {
                return Err(error(self.source, call, "a module is not callable"));
            };
            if self.graph.is_unittest_main(definition) {
                return self.unittest_main(call, definition.module);
            }
            let signature = self
                .functions
                .get(&definition)
                .ok_or_else(|| error(self.source, call, "definition is not a callable function"))?;
            let mut value = self.source_call(call, signature, None, 0)?;
            if self.module_scope
                && self.placement_only
                && let ExprKind::Call(_, args) = &mut value.kind
                && args.values.len() > call.arguments.len()
                && !calls::has_unpacking(call)
                && let Some(name) = self.placed_call_name(call)
                && let Some(sites) = &mut self.fixed_sites
                && sites.has_written_arguments(call, &args.values)
            {
                // Fixed calls append defaults after the source operands. A rebound callable
                // supplies its own defaults, while the checker retains the declared result.
                args.values.truncate(call.arguments.len());
                let mut placed = registered::values::bound_call(
                    call,
                    registered::values::callable_target(call),
                    registered::values::located_name(name),
                    std::mem::take(&mut args.values),
                );
                placed.ty = value.ty;
                sites.invoked(call, &placed);
                return Ok(placed);
            }
            self.record_positional_call(call, &value);
            return Ok(value);
        }
        if matches!(&*call.func, ast::Expr::Name(name) if self.names.contains_key(name.id.as_str()))
            || !matches!(&*call.func, ast::Expr::Name(_) | ast::Expr::Attribute(_))
        {
            let callable = self.expr(&call.func)?;
            if callable.ty == Type::CodecWriterClass {
                return self.codec_writer_new(callable, call);
            }
            return self.invoke(call, callable);
        }
        if let Some((attribute, base)) = attribute {
            if let Some(method) = ir::StrDescriptor::named(attribute.attr.as_str())
                && matches!(&*attribute.value, ast::Expr::Name(n) if n.id == "str")
                && !self.names.contains_key("str")
                && base.is_none()
            {
                return self.invoke_descriptor(call, inspect::descriptor(method), method);
            }
            if let Some(class) = self.class_reference_with_binding(&attribute.value, || base) {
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
                    attribute,
                    &format!(
                        "unsupported sealed standard-library export threading.{}",
                        attribute.attr
                    ),
                ));
            }
            if attribute.attr.as_str() == "from_bytes"
                && self.unshadowed_builtin(&attribute.value, "int")
                && call.arguments.keywords.is_empty()
                && let [input] = call.arguments.args.as_slice()
                && self.graph.session.scalar_type(self.module, input) == Some(Type::Bytes)
            {
                let value = self.expr(input)?;
                if value.ty == Type::Bytes {
                    return Ok(Expr {
                        ty: Type::Int,
                        kind: ExprKind::Builtin(Builtin::IntFromBytes, vec![value]),
                    });
                }
            }
            if attribute.attr.as_str() == "__hash__"
                && self.unshadowed_builtin(&attribute.value, "int")
            {
                let [arg] = call.arguments.args.as_slice() else {
                    return Err(error(
                        self.source,
                        call,
                        "int.__hash__ requires one receiver",
                    ));
                };
                if !call.arguments.keywords.is_empty() {
                    return Err(error(
                        self.source,
                        call,
                        "int.__hash__ takes no keyword arguments",
                    ));
                }
                let value = self.expr(arg)?;
                let receiver = self.coerce(self.integer_value(value), Type::Int, arg)?;
                return Ok(Expr {
                    ty: Type::Int,
                    kind: ExprKind::Builtin(Builtin::IntHash, vec![receiver]),
                });
            }
            self.check_namedtuple_asdict(attribute, None)?;
            let receiver = match receiver {
                Some(value) => value,
                None => self.expr(&attribute.value)?,
            };
            // A bytearray method that returns a changed copy is the bytes method on
            // the bytes it holds at the call, and its result a new bytearray.
            if receiver.ty == Type::ByteArray
                && matches!(
                    attribute.attr.as_str(),
                    "lower"
                        | "upper"
                        | "strip"
                        | "lstrip"
                        | "rstrip"
                        | "replace"
                        | "removeprefix"
                        | "removesuffix"
                        | "capitalize"
                        | "title"
                        | "swapcase"
                        | "zfill"
                        | "ljust"
                        | "rjust"
                        | "center"
                        | "expandtabs"
                        | "translate"
                )
            {
                let held = Expr {
                    ty: Type::Bytes,
                    kind: ExprKind::Builtin(Builtin::Bytes, vec![receiver]),
                };
                let changed = self.call_with_binding(call, Some(held), None)?;
                return Ok(if changed.ty == Type::Bytes {
                    self.bytearray_copy(changed)
                } else {
                    changed
                });
            }
            // A bytearray method that only reads the buffer and returns no
            // bytearray is the bytes method on the bytes it holds at the call.
            let receiver = if receiver.ty == Type::ByteArray
                && matches!(
                    attribute.attr.as_str(),
                    "decode"
                        | "hex"
                        | "startswith"
                        | "endswith"
                        | "find"
                        | "rfind"
                        | "index"
                        | "rindex"
                        | "count"
                        | "isalnum"
                        | "isalpha"
                        | "isascii"
                        | "isdigit"
                        | "islower"
                        | "isspace"
                        | "istitle"
                        | "isupper"
                ) {
                Expr {
                    ty: Type::Bytes,
                    kind: ExprKind::Builtin(Builtin::Bytes, vec![receiver]),
                }
            } else {
                receiver
            };
            if attribute.attr.as_str() == "count"
                && let ExprKind::Builtin(Builtin::Path(ir::PathOperation::Parts), mut operands) =
                    receiver.kind
            {
                self.reject_builtin_keywords(call)?;
                let [component] = call.arguments.args.as_ref() else {
                    return Err(error(
                        self.source,
                        call,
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
            if receiver.ty == Type::PythonObject {
                return self.call_object_method(call, attribute, receiver);
            }
            self.check_namedtuple_asdict(attribute, Some(receiver.ty))?;
            if let Some(result) =
                self.url_result_method(&receiver, attribute.attr.as_str(), call)?
            {
                return Ok(result);
            }
            if let Some(layout) = self.types.dispatcher(receiver.ty) {
                return self.single_dispatch_method(call, attribute, receiver, layout);
            }
            if let Some(wrapped) = self.callable_attribute(&receiver, attribute)? {
                return self.invoke(call, wrapped);
            }
            if attribute.attr.as_str() == "func"
                && let Some(func) = self.partial_attribute(&receiver, "func")
            {
                return self.invoke(call, func);
            }
            if receiver.ty == Type::ModuleNamespace
                && attribute.attr.as_str() == "keys"
                && call.arguments.is_empty()
            {
                return Ok(errno::op(
                    ir::ErrnoOperation::Keys,
                    Type::StringKeys,
                    vec![receiver],
                ));
            }
            if self.types.frozen_set_element(receiver.ty).is_some()
                && attribute.attr.as_str() == "copy"
                && call.arguments.is_empty()
            {
                return Ok(receiver);
            }
            if self.types.frozen_set_element(receiver.ty).is_some()
                && matches!(
                    attribute.attr.as_str(),
                    "add" | "discard" | "remove" | "pop" | "clear" | "update"
                )
            {
                return Err(error(
                    self.source,
                    attribute,
                    &format!("'frozenset' object has no attribute '{}'", attribute.attr),
                ));
            }
            if receiver.ty == Type::ImportException && attribute.attr.as_str() == "__init__" {
                return self.import_error(call, 41, Some(receiver));
            }
            let receiver = self.optional_stream(receiver, attribute.attr.as_str());
            if matches!(receiver.ty, Type::NamedException(_))
                && matches!(attribute.attr.as_str(), "__init__" | "__post_init__")
            {
                return Err(error(
                    self.source,
                    call,
                    "reinitializing an existing exception payload is unsupported",
                ));
            }
            let receiver = Self::exception_record(receiver);
            let receiver = self.checked_record_receiver(Self::weak_target(receiver), attribute);
            if attribute.attr.as_str() == "get" && self.dict_or_record(receiver.ty).is_some() {
                return self.dict_or_record_get(receiver, attribute, call);
            }
            if self.types.is_record_union(receiver.ty) {
                // Each member lowers this call again with its own exact receiver view.
                return self.dispatch_union(receiver, call, |checker, member| {
                    checker.call_on(call, Some(member))
                });
            }
            if let Type::Class(class) = receiver.ty {
                if self.classes.declarations.definitions[class]
                    .exception_aliases
                    .contains_key(attribute.attr.as_str())
                {
                    return self
                        .exception_alias_call(call, attribute, class, Some(receiver))
                        .map(Option::unwrap);
                }
                if let Some(field) = self.classes.declarations.definitions[class]
                    .fields
                    .iter()
                    .position(|field| field.name == attribute.attr.as_str())
                    && let ty @ (Type::Class(target) | Type::WeakProxy(target)) =
                        self.classes.fields[class][field]
                    && (matches!(ty, Type::WeakProxy(_))
                        || self.classes.methods[target].contains_key("__call__"))
                {
                    return self.invoke(
                        call,
                        Expr {
                            ty,
                            kind: ExprKind::Field(Box::new(receiver), field),
                        },
                    );
                }
                return self.class_method_call(call, attribute, class, Some(receiver));
            }
            if let Type::IntEnum(class) | Type::StrEnum(class) | Type::Enum(class) = receiver.ty
                && self.classes.methods[class].contains_key(attribute.attr.as_str())
            {
                return self.class_method_call(call, attribute, class, Some(receiver));
            }
            if attribute.attr.as_str() == "zfill"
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
                && attribute.attr.as_str() == "get"
            {
                return self.chainmap_get(call, receiver, key, value);
            }
            if matches!(
                receiver.ty,
                Type::JsonRoot | Type::JsonValue | Type::JsonObject
            ) && attribute.attr.as_str() == "get"
            {
                return self.json_get(receiver, call);
            }
            let receiver = if matches!(
                attribute.attr.as_str(),
                "append" | "pop" | "extend" | "sort" | "clear" | "reverse"
            ) {
                self.json_mutation_receiver(receiver, call)?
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
            if matches!(receiver.ty, Type::Coroutine(_)) && attribute.attr.as_str() == "send" {
                return Err(self.object_builtin_error_with_checked_calls("coroutine.send", call));
            }
            if matches!(
                receiver.ty,
                Type::TaskGroup | Type::EventLoop | Type::Task(_)
            ) {
                return self.task_method(receiver, attribute, call);
            }
            let receiver = if receiver.ty == Type::ByteArray && attribute.attr.as_str() == "decode"
            {
                // Decoding reads the buffer as it is now.
                Expr {
                    ty: Type::Bytes,
                    kind: ExprKind::Builtin(Builtin::Bytes, vec![receiver]),
                }
            } else {
                receiver
            };
            if receiver.ty == Type::ByteArray {
                let mut args = vec![receiver];
                let method = match (
                    attribute.attr.as_str(),
                    call.arguments.args.as_ref(),
                    call.arguments.keywords.as_ref(),
                ) {
                    ("append", [arg], []) => {
                        let value = self.expr(arg)?;
                        if !matches!(value.ty, Type::Int | Type::Bool | Type::IntEnum(_)) {
                            return Err(self.object_builtin_error("bytearray.append", call));
                        }
                        args.push(self.index_value(value, arg)?);
                        Builtin::ByteArrayAppend
                    }
                    ("extend", [arg], []) => {
                        let value = self.expr(arg)?;
                        if !matches!(value.ty, Type::Bytes | Type::ByteArray) {
                            return Err(self.object_builtin_error("bytearray.extend", call));
                        }
                        args.push(value);
                        Builtin::ByteArrayExtend
                    }
                    ("reverse", [], []) => Builtin::ByteArrayReverse,
                    _ => return Err(self.object_builtin_error("bytearray method", call)),
                };
                return Ok(Expr {
                    ty: Type::None,
                    kind: ExprKind::Builtin(method, args),
                });
            }
            if let Some(element) = self.types.deque_element(receiver.ty) {
                return self.deque_method(call, attribute, receiver, element);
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
            if matches!(receiver.ty, Type::Str | Type::StrLiteral(_))
                && attribute.attr.as_str() == "encode"
            {
                if codecs::names_punycode(call) {
                    return Ok(Expr {
                        ty: Type::Bytes,
                        kind: ExprKind::Builtin(
                            Builtin::Native("imre_net_punycode_encode"),
                            vec![Self::string_value(receiver)],
                        ),
                    });
                }
                return self.str_encode(Self::string_value(receiver), call);
            }
            if receiver.ty == Type::Bytes
                && attribute.attr.as_str() == "decode"
                && codecs::names_punycode(call)
            {
                return Ok(Expr {
                    ty: Type::Str,
                    kind: ExprKind::Builtin(
                        Builtin::Native("imre_net_punycode_decode"),
                        vec![receiver],
                    ),
                });
            }
            if receiver.ty == Type::Bytes && attribute.attr.as_str() == "decode" {
                if call.arguments.keywords.is_empty() {
                    let builtin = match call.arguments.args.as_ref() {
                        [] => Some(Builtin::Decode),
                        [ast::Expr::StringLiteral(s)] => codecs::bytes_decoder(s.value.to_str())
                            .filter(|op| matches!(op, Builtin::Decode | Builtin::DecodeAscii)),
                        _ => None,
                    };
                    if let Some(builtin) = builtin {
                        return Ok(Expr {
                            ty: Type::Str,
                            kind: ExprKind::Builtin(builtin, vec![receiver]),
                        });
                    }
                }
                if !call.arguments.is_empty() {
                    if self.graph.strict() {
                        // The registry holds fewer codecs than CPython.
                        return Err(self.scoped_builtin_error("bytes.decode", call));
                    }
                    // Any other codec or error handler is looked up by name at run time.
                    return self.bytes_decode(receiver, call);
                }
            }
            if receiver.ty == Type::CodecInfo {
                return self.codec_method(receiver, attribute, call);
            }
            if receiver.ty == Type::Poll {
                return self.poll_method(receiver, attribute, call);
            }
            if receiver.ty == Type::Socket {
                return self.socket_method(receiver, attribute, call);
            }
            if matches!(receiver.ty, Type::Thread | Type::ThreadLock) {
                return self.thread_method(receiver, attribute, call);
            }
            if matches!(receiver.ty, Type::ThreadPool | Type::Future(_)) {
                return self.pool_method(receiver, attribute, call);
            }
            if let Type::Native(class) = receiver.ty {
                return self.native_method(
                    crate::netstd::Receiver::Class(class),
                    receiver,
                    attribute,
                    call,
                );
            }
            if receiver.ty == Type::Bytes
                && crate::netstd::native_method(crate::netstd::Receiver::Bytes, &attribute.attr)
                    .is_some()
            {
                return self.native_method(
                    crate::netstd::Receiver::Bytes,
                    receiver,
                    attribute,
                    call,
                );
            }
            if receiver.ty == Type::CodecWriter {
                return self.codec_writer_method(receiver, attribute, call);
            }
            let method = attribute.attr.as_str();
            if receiver.ty == Type::Float && method == "hex" {
                return Err(self.scoped_builtin_error("float.hex", call));
            }
            if receiver.ty == Type::Float && method == "is_integer" && call.arguments.is_empty() {
                return Ok(Expr {
                    ty: Type::Bool,
                    kind: ExprKind::Builtin(Builtin::FloatIsInteger, vec![receiver]),
                });
            }
            if (method == "to_bytes"
                || (matches!(method, "bit_count" | "bit_length" | "__hash__")
                    && call.arguments.args.is_empty()
                    && call.arguments.keywords.is_empty()))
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
                    .map_err(|_| self.object_runtime_export("int.to_bytes", call))?;
                return Ok(self.ordered_builtin(Builtin::IntToBytes, Type::Bytes, args));
            }
            if receiver.ty == Type::Hash {
                return self.hash_method(receiver, attribute, call);
            }
            if receiver.ty == Type::JsonEncoder && attribute.attr.as_str() == "encode" {
                return self.json_encoder_method(receiver, call);
            }
            if receiver.ty == Type::JsonDecoder && attribute.attr.as_str() == "decode" {
                let args =
                    self.arguments(call, &[parameter("s", Type::Str, None)], Some(receiver))?;
                return Ok(self.ordered_builtin(Builtin::JsonDecoderDecode, Type::JsonRoot, args));
            }
            if receiver.ty == Type::ZipInfo
                && attribute.attr.as_str() == "is_dir"
                && call.arguments.is_empty()
            {
                return Ok(Expr {
                    ty: Type::Bool,
                    kind: ExprKind::Builtin(Builtin::ZipField(ir::ZipField::IsDir), vec![receiver]),
                });
            }
            if receiver.ty == Type::ZipFile {
                return self.zipfile_method(receiver, attribute, call);
            }
            if calendar::boxed_member(receiver.ty, attribute.attr.as_str()) {
                return Err(self.object_runtime_export("datetime instance member", attribute));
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
            if receiver.ty == Type::HandlerLock {
                return self.handler_lock_method(receiver, attribute.attr.as_str(), call);
            }
            if receiver.ty == Type::Logger {
                return self.logger_method(receiver, attribute, call);
            }
            if matches!(
                attribute.attr.as_str(),
                "splitlines"
                    | "capitalize"
                    | "title"
                    | "swapcase"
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
                let value = self.splitlines_or_unary_text(
                    Self::string_value(receiver),
                    attribute.attr.as_str(),
                    call,
                )?;
                return Ok(self.bound_builtin_result(call, attribute, value));
            }
            if attribute.attr.as_str() == "expandtabs"
                && matches!(receiver.ty, Type::Str | Type::StrLiteral(_))
            {
                return self.expandtabs(Self::string_value(receiver), call);
            }
            if receiver.ty == Type::BuiltinClass
                && matches!(attribute.attr.as_str(), "removeprefix" | "removesuffix")
                && self.graph.session.is_known_class(
                    self.module,
                    &attribute.value,
                    ty_python_semantic::types::KnownClass::Str,
                )
            {
                return self.registered_method_call(call, attribute, receiver, Type::Str);
            }
            if matches!(attribute.attr.as_str(), "lower" | "upper")
                && matches!(receiver.ty, Type::Str | Type::StrLiteral(_))
            {
                let value =
                    self.text_method(Self::string_value(receiver), attribute.attr.as_str(), call)?;
                return Ok(self.bound_builtin_result(call, attribute, value));
            }
            if matches!(receiver.ty, Type::Str | Type::StrLiteral(_))
                && let Some(method) = stdlib::registered_string_method(call)
            {
                let result = if receiver.ty == Type::Str
                    && matches!(method.attr.as_str(), "removeprefix" | "removesuffix")
                    && self.graph.modules[self.module].parsed.syntax().body.iter().any(|stmt| {
                        matches!(stmt, ast::Stmt::ClassDef(class)
                            if class.arguments.as_ref().is_some_and(|args| args.args.iter().any(|base|
                                self.graph.session.is_known_class(self.module, base, ty_python_semantic::types::KnownClass::Str)))
                            && class.body.iter().any(|stmt|
                                matches!(stmt, ast::Stmt::FunctionDef(function) if function.name.as_str() == method.attr.as_str())))
                    })
                {
                    Type::PythonObject
                } else {
                    Type::Str
                };
                return self.registered_method_call(
                    call,
                    method,
                    Self::string_value(receiver),
                    result,
                );
            }
            if attribute.attr.as_str() == "format"
                && matches!(receiver.ty, Type::Str | Type::StrLiteral(_))
            {
                return self.string_format_call(Self::string_value(receiver), call, attribute);
            }
            if attribute.attr.as_str() == "translate"
                && matches!(receiver.ty, Type::Str | Type::StrLiteral(_))
            {
                return self.translate_method(Self::string_value(receiver), call);
            }
            if receiver.ty == Type::Str {
                match attribute.attr.as_str() {
                    "join" => return self.join_call(receiver, call),
                    "replace" => {
                        let value = self.replace_call(receiver, call)?;
                        return Ok(self.bound_builtin_result(call, attribute, value));
                    }
                    "split" | "rsplit" | "strip" | "lstrip" | "rstrip" | "startswith"
                    | "endswith" | "find" | "partition" => {
                        let value = self.text_method(receiver, attribute.attr.as_str(), call)?;
                        return Ok(self.bound_builtin_result(call, attribute, value));
                    }
                    _ => {}
                }
            }
            if attribute.attr.as_str() == "__missing__"
                && self.types.is_default_list_dict(receiver.ty)
            {
                return self.defaultdict_missing(call, receiver, &call.arguments.args);
            }
            if self.types.is_counter(receiver.ty) {
                match attribute.attr.as_str() {
                    "elements" => return self.counter_elements(call, Some(receiver)),
                    "most_common" => return self.counter_most_common(call, Some(receiver)),
                    "update" => return self.counter(call, Some(receiver), None),
                    "subtract" => {
                        return self.counter_counts(call, Some(receiver), None, Binary::Subtract);
                    }
                    "total"
                        if call.arguments.args.is_empty() && call.arguments.keywords.is_empty() =>
                    {
                        return Ok(Expr {
                            ty: Type::Int,
                            kind: ExprKind::Builtin(Builtin::CounterTotal, vec![receiver]),
                        });
                    }
                    _ => {}
                }
            }
            if attribute.attr.as_str() == "update"
                && let Some((key, value)) = self.types.mapping(receiver.ty)
            {
                return self.dict_update(call, receiver, key, value);
            }
            if attribute.attr.as_str() == "reverse" && self.types.element(receiver.ty).is_some() {
                return self.sequence_reverse(stdlib::ReverseSequence::List, Some(receiver), call);
            }
            if attribute.attr.as_str() == "sort" && self.types.element(receiver.ty).is_some() {
                return self.list_sort(receiver, call);
            }
            if attribute.attr.as_str() == "union"
                && let Some(key) = self.types.any_set_element(receiver.ty)
            {
                let [arg] = call.arguments.args.as_ref() else {
                    return Err(self.object_builtin_error("set.union", call));
                };
                if !call.arguments.keywords.is_empty() || arg.is_starred_expr() {
                    return Err(self.object_builtin_error("set.union", call));
                }
                let (other, other_key) = self.union_operand(arg)?;
                if other_key != Some(key) {
                    return Err(self.object_builtin_error("set.union", call));
                }
                let (ty, frozen) = (
                    receiver.ty,
                    self.types.frozen_set_element(receiver.ty).is_some(),
                );
                let result = Expr {
                    ty: self.types.set(key),
                    kind: ExprKind::Builtin(Builtin::KeyUnion, vec![receiver, other]),
                };
                return Ok(if frozen {
                    Self::frozen(result, ty)
                } else {
                    result
                });
            }
            if matches!(
                receiver.ty,
                Type::Context | Type::ContextVar(_) | Type::ContextToken(_)
            ) {
                return self.context_method(receiver, attribute.attr.as_str(), call);
            }
            if receiver.ty == Type::TextOutput {
                return self.text_output_method(receiver, attribute, call);
            }
            if receiver.ty == Type::StringIO
                && matches!(
                    attribute.attr.as_str(),
                    "getvalue" | "read" | "readline" | "readlines" | "seek" | "tell" | "truncate"
                )
            {
                return self.string_io_method(receiver, attribute.attr.as_str(), call);
            }
            if attribute.attr.as_str() == "fromkeys" && self.types.mapping(receiver.ty).is_some() {
                return self.dict_fromkeys(call, None, Some(receiver));
            }
            if receiver.ty == Type::BinaryIO && attribute.attr.as_str() == "writelines" {
                return Err(self.object_builtin_error("binary writelines", call));
            }
            if attribute.attr.as_str() == "__getitem__"
                && let Some((key, value)) = self.types.mapping(receiver.ty)
                && receiver.ty == self.types.dict(key, value)
            {
                if let [index] = call.arguments.args.as_ref()
                    && call.arguments.keywords.is_empty()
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
                && let Some(value) =
                    self.string_io_protocol(&receiver, attribute.attr.as_str(), call)?
            {
                return Ok(value);
            }
            if matches!(
                receiver.ty,
                Type::TextIO | Type::StringIO | Type::BinaryIO | Type::BytesIO
            ) {
                let binary = matches!(receiver.ty, Type::BinaryIO | Type::BytesIO);
                let data_type = if binary { Type::Bytes } else { Type::Str };
                if binary
                    && attribute.attr.as_str() == "seek"
                    && let [offset, rest @ ..] = call.arguments.args.as_ref()
                    && rest.len() <= 1
                {
                    let offset = self.expr_expected(offset, Type::Int)?;
                    let whence = match rest {
                        [whence] => self.expr_expected(whence, Type::Int)?,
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
                let method = match (receiver.ty, attribute.attr.as_str()) {
                    (Type::BytesIO, "read1") => "read",
                    (_, method) => method,
                };
                let (builtin, ty) = match (method, call.arguments.args.len()) {
                    ("getbuffer", _) if receiver.ty == Type::BytesIO => {
                        return Err(self.object_builtin_error("BytesIO.getbuffer", call));
                    }
                    ("readinto", _) if binary => {
                        return Err(self.object_builtin_error("binary readinto", call));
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
                    ("tell", 0) if binary => (Builtin::BinaryTell, Type::Int),
                    ("getvalue", 0) if binary => (Builtin::BytesIoValue, Type::Bytes),
                    ("readline", 0) => (Builtin::FileReadline, data_type),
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
                        return self.unsupported_method_call(
                            call,
                            attribute,
                            receiver,
                            "supported file methods are read(), binary read(size), readline(), write(data), flush(), and close()",
                        );
                    }
                };
                let mut args = vec![receiver];
                if let Some(value) = call.arguments.args.first() {
                    let parameter = if matches!(builtin, Builtin::BinaryReadSize) {
                        Type::Int
                    } else {
                        data_type
                    };
                    args.push(self.expr_expected(value, parameter)?);
                }
                return Ok(Expr {
                    ty,
                    kind: ExprKind::Builtin(builtin, args),
                });
            }
            if self.types.generator_element(receiver.ty).is_some()
                && attribute.attr.as_str() == "close"
                && call.arguments.is_empty()
            {
                // Closing resumes a suspended frame as an early return.
                return Ok(contexts::op(
                    ir::ProcessOperation::GeneratorClose,
                    Type::None,
                    vec![receiver],
                ));
            }
            if receiver.ty == Type::Bytes
                && attribute.attr.as_str() == "hex"
                && call.arguments.is_empty()
            {
                return Ok(Expr {
                    ty: Type::Str,
                    kind: ExprKind::Builtin(Builtin::BytesHex, vec![receiver]),
                });
            }
            if let Some((key_type, value_type)) = self.types.mapping(receiver.ty) {
                if attribute.attr.as_str() == "popitem" {
                    return self.dict_popitem(call, receiver, &call.arguments.args);
                }
                if attribute.attr.as_str() == "copy" {
                    if !call.arguments.is_empty() {
                        return Err(error(self.source, call, "dict.copy() takes no arguments"));
                    }
                    return Ok(Expr {
                        ty: receiver.ty,
                        kind: ExprKind::Builtin(Builtin::DictCopy, vec![receiver]),
                    });
                }
                if attribute.attr.as_str() == "setdefault" {
                    return self.dict_setdefault(call, receiver, &call.arguments.args);
                }
                if attribute.attr.as_str() == "clear"
                    && call.arguments.args.is_empty()
                    && call.arguments.keywords.is_empty()
                {
                    return Ok(Expr {
                        ty: Type::None,
                        kind: ExprKind::Builtin(Builtin::DictClear, vec![receiver]),
                    });
                }
                if attribute.attr.as_str() == "keys"
                    && call.arguments.args.is_empty()
                    && let Some(view) = key_view
                {
                    *view = true;
                    return Ok(receiver);
                }
                if matches!(attribute.attr.as_str(), "keys" | "values" | "items")
                    && call.arguments.is_empty()
                {
                    return Err(self.scoped_builtin_error("dictionary view", call));
                }
                let pop = attribute.attr.as_str() == "pop";
                if (!pop && attribute.attr.as_str() != "get")
                    || !(1..=2).contains(&call.arguments.args.len())
                {
                    return Err(error(
                        self.source,
                        call,
                        "supported dictionary methods are clear(), copy(), update(), get(key[, default]), pop(key[, default]), popitem() on plain dictionaries, loop-head items(), and keys() in a key union",
                    ));
                }
                let integer = (!pop && matches!(key_type, Type::IntEnum(_))).then_some(Type::Int);
                let key = self.expr_expected_or(&call.arguments.args[0], key_type, integer)?;
                if !pop
                    && call.arguments.args.len() == 1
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
                let (builtin, ty) = if let Some(default) = call.arguments.args.get(1) {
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
                return Ok(self.bound_builtin_result(call, attribute, value));
            }
            if let Some(method) = self.boxed_set_method(attribute, Some(receiver.ty)) {
                return Err(self.object_builtin_error(method, call));
            }
            if let Some(element) = self.types.set_element(receiver.ty) {
                let builtin = match attribute.attr.as_str() {
                    "add" if call.arguments.args.len() == 1 => Builtin::SetAdd,
                    "discard" if call.arguments.args.len() == 1 => Builtin::SetDiscard,
                    _ => {
                        return self.unsupported_method_call(
                            call,
                            attribute,
                            receiver,
                            "supported set methods are add(value) and discard(value)",
                        );
                    }
                };
                let stopped = self.terminating_operand(&receiver);
                let arg = &call.arguments.args[0];
                let value = if !stopped
                    && matches!(builtin, Builtin::SetAdd)
                    && let Some(owner) = self.inferred_storage(&receiver)
                {
                    self.inserted_operand(&owner, false, arg, element)?
                } else {
                    self.expr_in_context(
                        arg,
                        element,
                        |_, _| stopped,
                        Self::coerce,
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
            if let Some(word) = self.dyn_word(&receiver)
                && !self.dyn_method_classes(attribute.attr.as_str()).is_empty()
                && self.dynamic_fallback(call, selectors::VALUE_METHODS)
            {
                // No fixed operation took this receiver; its class answers at run time.
                return self.dyn_method_call(word, call, attribute);
            }
            if receiver.ty == Type::ObjectValue
                && matches!(
                    attribute.attr.as_str(),
                    "read" | "write" | "seek" | "tell" | "close" | "getvalue"
                )
            {
                return Err(error(
                    self.source,
                    call,
                    "stream methods on an object value require an isinstance guard for io.BytesIO or io.StringIO",
                ));
            }
            let Some(element) = self.types.element(receiver.ty) else {
                if self
                    .graph
                    .session
                    .missing_literal_attribute(self.module, attribute)
                {
                    return self.registered_method_call(
                        call,
                        attribute,
                        receiver,
                        Type::ObjectValue,
                    );
                }
                if attribute.attr.as_str() == "__repr__"
                    && self.unshadowed_builtin(&attribute.value, "object")
                    && self.graph.session.is_known_class(
                        self.module,
                        &attribute.value,
                        ty_python_semantic::types::KnownClass::Object,
                    )
                    && registered::values::fixed_positional_arguments(call)
                    && let [arg] = call.arguments.args.as_slice()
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
                    return Err(self.object_runtime_export("object.__repr__", call));
                }
                let kind = match receiver.kind {
                    ExprKind::Local(slot)
                        if self.inference.is_some()
                            && !self.declared_slots.contains_key(&slot)
                            && self
                                .graph
                                .session
                                .is_dynamic_receiver(self.module, &attribute.value) =>
                    {
                        Kind::InferredMethodReceiver(slot)
                    }
                    _ => Kind::Ordinary,
                };
                return Err(self.classified_error(kind, call, selectors::VALUE_METHODS));
            };
            let append = if self.joined_lines.writes_buffer(call.range()) {
                Builtin::JoinBufferAppend
            } else {
                Builtin::Append
            };
            let declaration = self.value_declaration(&receiver);
            if attribute.attr.as_str() == "extend" && call.arguments.args.len() == 1 {
                return self
                    .extend_list(
                        receiver,
                        &call.arguments.args[0],
                        Some((attribute, call)),
                        append,
                    )
                    .map_err(|e| e.expected_from(declaration, call.range()));
            }
            let mut args = Vec::new();
            let (builtin, ty) = match attribute.attr.as_str() {
                "append" if call.arguments.args.len() == 1 => {
                    let arg = &call.arguments.args[0];
                    let coerce_item =
                        if self.checked_call_contracts && matches!(append, Builtin::Append) {
                            Self::coerce_python_item
                        } else {
                            Self::coerce
                        };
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
                                    .unconditional_parameter(&attribute.value).is_some())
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
                        self.coerce(value, element, arg)?
                    } else if let Some(owner) = self.inferred_storage(&receiver)
                        && !self.checked_call_contracts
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
                    (append, Type::None)
                }
                "pop" if call.arguments.args.is_empty() => (Builtin::Pop, element),
                "insert"
                    if call.arguments.args.len() == 2
                        && call.arguments.keywords.is_empty()
                        && matches!(receiver.ty, Type::ListInt | Type::List(_))
                        && !self.types.is_value_struct(element) =>
                {
                    self.list_insert_operands(call, &receiver, element, &mut args)?;
                    (Builtin::ListInsert, Type::None)
                }
                // The runtime compares these members without running user code.
                "remove"
                    if call.arguments.args.len() == 1
                        && call.arguments.keywords.is_empty()
                        && matches!(receiver.ty, Type::ListInt | Type::List(_))
                        && matches!(element, Type::Int | Type::Str | Type::Bytes) =>
                {
                    self.keep_module_list_layout(&receiver);
                    args.push(self.expr_expected(&call.arguments.args[0], element)?);
                    (Builtin::ListRemove, Type::None)
                }
                "clear" if call.arguments.args.is_empty() => (Builtin::ListClear, Type::None),
                "index" => {
                    return self.registered_method_call(call, attribute, receiver, Type::Int);
                }
                _ => {
                    return self.unsupported_method_call(
                        call,
                        attribute,
                        receiver,
                        "supported list methods are append(value), extend(iterable), insert(index, value), remove(value), pop(), and clear()",
                    );
                }
            };
            if self.checked_call_contracts && !matches!(builtin, Builtin::JoinBufferAppend) {
                self.frame_arguments = FrameArguments::Python;
                return Ok(registered::values::bound_call(
                    call,
                    registered::values::method_target(attribute),
                    receiver,
                    args,
                ));
            }
            args.insert(0, receiver);
            let value = Expr {
                ty,
                kind: ExprKind::Builtin(builtin, args),
            };
            // Only the joined-lines rewrite substitutes a private buffer for the list.
            if let Some(sites) = &mut self.fixed_sites
                && !matches!(value.kind, ExprKind::Builtin(Builtin::JoinBufferAppend, _))
                && registered::values::fixed_positional_arguments(call)
            {
                sites.method(call, attribute, &value);
            }
            return Ok(value);
        }
        let ast::Expr::Name(name) = &*call.func else {
            return Err(error(
                self.source,
                call,
                "only statically bound direct calls are supported",
            ));
        };
        self.named_builtin_call(call, name.id.as_str())
    }

    /// Keep the source method binding when the Python frame can pass the original operands.
    fn bound_builtin_result(
        &mut self,
        call: &ast::ExprCall,
        field: &ast::ExprAttribute,
        value: Expr,
    ) -> Expr {
        if registered::values::fixed_positional_arguments(call)
            && let Some(sites) = &mut self.fixed_sites
            && sites.method(call, field, &value)
        {
            self.frame_arguments = FrameArguments::Python;
        }
        value
    }

    fn named_builtin_call(&mut self, call: &ast::ExprCall, name: &str) -> Result<Expr, String> {
        const UNSUPPORTED_ARGUMENTS: &str = "unknown function or unsupported builtin arguments";

        // `frozenset({"a", "b"})`: a set display of string literals holds the same
        // strings as a list of them, which the immutable string set is built from.
        if name == "frozenset"
            && call.arguments.keywords.is_empty()
            && let [ast::Expr::Set(display)] = call.arguments.args.as_ref()
            && display
                .elts
                .iter()
                .all(|element| matches!(element, ast::Expr::StringLiteral(_)))
            && self.unshadowed_builtin(&call.func, "frozenset")
        {
            let strings = display
                .elts
                .iter()
                .map(|element| self.expr_expected(element, Type::Str))
                .collect::<Result<Vec<_>, _>>()?;
            let list = Expr {
                ty: self.types.list(Type::Str),
                kind: ExprKind::List(strings),
            };
            return Ok(Expr {
                ty: Type::FrozenStrings,
                kind: ExprKind::Builtin(Builtin::FreezeStrings, vec![list]),
            });
        }

        // Passing stderr as a positional value displays the open text stream.
        if matches!(name, "print" | "repr" | "str")
            && call.arguments.keywords.is_empty()
            && call
                .arguments
                .args
                .iter()
                .any(|arg| self.resolve(arg) == Some(Binding::Intrinsic(Intrinsic::Stderr)))
            && (name == "print" || call.arguments.args.len() == 1)
        {
            let mut pieces = Vec::new();
            for arg in &call.arguments.args {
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
            && let [field] = call.arguments.keywords.as_slice()
            && field
                .arg
                .as_ref()
                .is_some_and(|name| name.as_str() == "file")
            && self.resolve(&field.value) == Some(Binding::Intrinsic(Intrinsic::Stderr))
            && call.arguments.args.len() <= 1
        {
            let text = match call.arguments.args.first() {
                Some(text) => self.expr_expected(text, Type::Str)?,
                None => unpacking::string(""),
            };
            return Ok(Expr {
                ty: Type::None,
                kind: ExprKind::Builtin(Builtin::StderrLine, vec![text]),
            });
        }
        if self.unshadowed_builtin(&call.func, "tuple")
            && call.arguments.keywords.is_empty()
            && let [source @ ast::Expr::Generator(_)] = call.arguments.args.as_ref()
        {
            return self.collect_tuple([(source, Some(source))]);
        }
        match name {
            "list" => return self.list_call(call, None),
            "sorted" => return self.sorted_call(call, None),
            "abs" => return self.abs_call(call),
            "pow" => return self.pow_call(call),
            "next" => return self.next_cursor(call),
            "iter" if call.arguments.args.len() == 1 => return self.iter_cursor(call),
            "sum" => return self.sum_call(call),
            "min" | "max" => return self.extremum_call(call, name == "min"),
            "any" | "all" => return self.quantifier_call(call, name == "all"),
            "map" if self.unshadowed_builtin(&call.func, name) => {
                return self.bind_registered_builtin_call(call, name, Vec::new());
            }
            "map" | "filter" | "zip" | "reversed" | "enumerate" | "range" => {
                return Err(error(
                    self.source,
                    call,
                    "iterator values require an immediate for, comprehension, list, sum, any, or all consumer",
                ));
            }
            _ => {}
        }
        if name == "ord" && !self.names.contains_key("ord") && self.resolve(&call.func).is_none() {
            return self.ordinal_call(call);
        }
        if name == "ascii"
            && !self.names.contains_key("ascii")
            && self.resolve(&call.func).is_none()
        {
            return self.ascii_call(call);
        }
        if name == "str"
            && self.registered.is_none()
            && !self.graph.strict()
            && self.unshadowed_builtin(&call.func, "str")
            && let Some(decoded) = self.str_decoding_call(call)?
        {
            return Ok(decoded);
        }
        let keywords = self.reject_builtin_keywords(call);
        if name == "bool" {
            keywords?;
            return match call.arguments.args.as_ref() {
                [] => Ok(Expr::boolean(false)),
                [value] => self.condition_at(value, Some(call.into())),
                _ => Err(error(
                    self.source,
                    call,
                    "bool accepts zero or one positional argument",
                )),
            };
        }
        if name == "bytes" {
            keywords?;
            let value = match call.arguments.args.as_ref() {
                [] => {
                    return Ok(Expr {
                        ty: Type::Bytes,
                        kind: ExprKind::Bytes(Vec::new()),
                    });
                }
                [value @ (ast::Expr::List(_) | ast::Expr::ListComp(_))] => {
                    self.expr_expected(value, Type::ListInt)?
                }
                [value] => self.expr(value)?,
                _ => {
                    return Err(error(
                        self.source,
                        call,
                        "bytes accepts zero arguments or one int, bytes, bytearray, integer list, or integer tuple argument",
                    ));
                }
            };
            if let Some(converted) =
                self.special_builtin(name, std::slice::from_ref(&value), call)?
            {
                return Ok(converted);
            }
            let value = if self.types.var_tuple_element(value.ty) == Some(Type::Int)
                || self
                    .types
                    .fields(value.ty)
                    .is_some_and(|fields| fields.iter().all(|&f| f == Type::Int))
            {
                let input = self.iteration_value(value, false, call)?;
                self.collect_list(input, false, Some(Type::Int), call)?
            } else {
                value
            };
            if !matches!(
                value.ty,
                Type::Int | Type::ListInt | Type::Bytes | Type::ByteArray
            ) {
                if value.ty == Type::PythonObject {
                    return Ok(self.registered_builtin_call(call, name, vec![value]));
                }
                return Err(error(
                    self.source,
                    call,
                    "bytes expects an int, bytes, bytearray, integer list, or integer tuple",
                ));
            }
            return Ok(Expr {
                ty: Type::Bytes,
                kind: ExprKind::Builtin(Builtin::Bytes, vec![value]),
            });
        }
        let tuple_dir = self.unshadowed_builtin(&call.func, "dir")
            && call.arguments.keywords.is_empty()
            && call.arguments.args.len() == 1;
        if tuple_dir {
            // Static tuple declarations may be used as constructors but not as first-class values.
            let target = &call.arguments.args[0];
            if self.unshadowed_builtin(target, "tuple")
                || matches!(
                    self.namedtuple_factory(self.resolve(target)),
                    Some((crate::types::TupleOrigin::Declaration(_), _))
                )
            {
                return Err(self.object_builtin_error("dir", call));
            }
        }
        let mut field_names = None;
        let mut args = Vec::with_capacity(call.arguments.args.len());
        if name == "float"
            && let [arg] = call.arguments.args.as_ref()
        {
            self.admit_float_sums([arg]);
        }
        for arg in &call.arguments.args {
            let value = match self.expr(arg) {
                Ok(value) => value,
                // Preserve this binder's original refusal on the live path.
                Err(failure) => return Err(keywords.err().unwrap_or(failure)),
            };
            if self.terminating_operand(&value)
                && (imre_ast::providers::BUILTIN_FUNCTIONS.contains(&name)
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
            args.push(value);
        }
        if name == "round"
            && args.len() == 1
            && let [keyword] = call.arguments.keywords.as_ref()
            && keyword.arg.as_deref() == Some("ndigits")
        {
            // `ndigits` is the one builtin argument here that may be given by name.
            args.push(self.expr(&keyword.value)?);
        } else {
            keywords?;
        }
        if let Some(value) = self.special_builtin(name, &args, call)? {
            return Ok(value);
        }
        if name == "round"
            && self.registered.is_none()
            && self.unshadowed_builtin(&call.func, name)
            && let Some(rounded) = self.rounded(&args)
        {
            return Ok(rounded);
        }
        // CPython shows a set in the slot order of its hash table. The native table
        // keeps insertion order, so the text would differ for two or more members.
        if matches!(name, "print" | "str")
            && self.registered.is_none()
            && let Some(position) = args
                .iter()
                .position(|arg| self.types.any_set_element(arg.ty).is_some())
            && self.unshadowed_builtin(&call.func, name)
        {
            return Err(error(
                self.source,
                &call.arguments.args[position],
                "the text of a set follows CPython's hash table order, which the native set does not keep; show sorted(...) of it",
            ));
        }
        if name == "str" && args.len() == 1 && args[0].ty == Type::ByteArray {
            // The text of a bytearray is its representation.
            return Ok(Expr {
                ty: Type::Str,
                kind: ExprKind::Builtin(Builtin::Repr, args),
            });
        }
        if name == "str" && args.len() == 1 {
            return self.checked_string(args.into_iter().next().unwrap(), call, true);
        }
        if self.unshadowed_builtin(&call.func, "str")
            && call.arguments.keywords.is_empty()
            && let [bytes, encoding] = args.as_slice()
            && matches!(bytes.ty, Type::Bytes | Type::ByteArray)
            && let ExprKind::Str(name) = &encoding.kind
            && let Some(builtin @ (Builtin::DecodeAscii | Builtin::DecodeLatin1)) =
                codecs::bytes_decoder(name)
        {
            // str(bytes, encoding) decodes the buffer even when bytes.decode is overridden.
            args.truncate(1);
            if args[0].ty == Type::ByteArray {
                // A bytearray decodes the bytes it holds at the call.
                let buffer = args.pop().unwrap();
                args.push(Expr {
                    ty: Type::Bytes,
                    kind: ExprKind::Builtin(Builtin::Bytes, vec![buffer]),
                });
            }
            return Ok(Expr {
                ty: Type::Str,
                kind: ExprKind::Builtin(builtin, args),
            });
        }
        if tuple_dir && self.types.is_plain_or_declared_tuple(args[0].ty) {
            return Err(self.object_builtin_error("dir", call));
        }
        if let [operand] = args.as_slice()
            && self.unshadowed_builtin(&call.func, "type")
            && let Some(class) = match operand.ty {
                Type::StrLiteral(_) => Some("str"),
                Type::ByteArray => Some("bytearray"),
                Type::None => Some("NoneType"),
                ty => ty.builtin_scalar_name(),
            }
        {
            return Ok(partials::after(
                operand.clone(),
                annotations::class_value(class),
            ));
        }
        if let [proxy] = args.as_slice()
            && matches!(proxy.ty, Type::WeakProxy(_))
            && let Some(value) = self.weak_proxy_builtin(name, proxy.clone())
        {
            return Ok(value);
        }
        if self.unshadowed_builtin(&call.func, "tuple")
            && let [value] = args.as_slice()
            && let Some(tuple) = self.iterable_tuple(value)
        {
            return Ok(tuple);
        }
        if self.unshadowed_builtin(&call.func, "tuple")
            && let [value] = args.as_slice()
            && let Some(element) = self.types.generator_element(value.ty)
        {
            // A generator has no length: drain it into a list, then freeze that.
            let input = self.iteration_value(value.clone(), false, call)?;
            let list = self.collect_list(input, false, Some(element), call)?;
            return Ok(Expr {
                ty: self.types.var_tuple(element),
                kind: ExprKind::Builtin(Builtin::IterableTuple, vec![list]),
            });
        }
        if name == "tuple"
            && self.unshadowed_builtin(&call.func, "tuple")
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
                return Err(error(self.source, call, "hash requires one argument"));
            };
            return self.hash_builtin(value, call);
        }
        if args.len() == 1
            && (((args[0].ty.is_path() || self.types.payload(args[0].ty) == Some(Type::Str))
                && name == "print")
                || (args[0].ty == Type::PathInfo && matches!(name, "repr" | "print")))
        {
            let text = if self.types.payload(args[0].ty) == Some(Type::Str) {
                self.optional_text(args.into_iter().next().unwrap(), call)?
            } else {
                let op = if args[0].ty == Type::PathInfo {
                    ir::PathOperation::InfoRepr
                } else {
                    ir::PathOperation::Text
                };
                paths::operation(op, Type::Str, args)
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
            && matches!(
                args[0].ty,
                Type::Enum(_) | Type::IntEnum(_) | Type::BuiltinClass
            )
            && (matches!(args[0].ty, Type::Enum(_)) && name == "print"
                || args[0].ty == Type::BuiltinClass && matches!(name, "print" | "repr")
                || matches!(args[0].ty, Type::IntEnum(_)) && name == "repr")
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
            && value.ty == Type::FrozenStrings
        {
            return Ok(value.clone());
        }
        // `frozenset((a, b))`: a tuple display of strings holds what a list of them does.
        if name == "frozenset"
            && let [value] = args.as_slice()
            && let ExprKind::Tuple(items) = &value.kind
            && !items.is_empty()
            && items.iter().all(|item| item.ty == Type::Str)
        {
            let list = Expr {
                ty: self.types.list(Type::Str),
                kind: ExprKind::List(items.clone()),
            };
            return Ok(Expr {
                ty: Type::FrozenStrings,
                kind: ExprKind::Builtin(Builtin::FreezeStrings, vec![list]),
            });
        }
        if name == "frozenset"
            && args.len() == 1
            && self.types.element(args[0].ty) == Some(Type::Str)
        {
            return Ok(Expr {
                ty: Type::FrozenStrings,
                kind: ExprKind::Builtin(Builtin::FreezeStrings, args),
            });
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
                return Err(self.scoped_builtin_error("float divmod", call));
            }
            if args
                .iter()
                .all(|arg| arg.ty == Type::Calendar(ir::CalendarType::Delta))
            {
                return Err(self.object_runtime_export("timedelta divmod", call));
            }
            let mut body = Vec::with_capacity(2);
            let mut slots = Vec::with_capacity(2);
            for arg in args {
                self.expect(Type::Int, arg.ty, call)?;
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
            && self.unshadowed_builtin(&call.func, "repr")
        {
            return Err(self.scoped_builtin_error("subprocess.Popen repr", call));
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
        if name == "hasattr"
            && let [receiver, key] = args.as_slice()
            && receiver.ty == Type::SysImplementation
            && self.resolve(&call.func).is_none()
            && !self.names.contains_key("hasattr")
        {
            self.reject_builtin_keywords(call)?;
            let key = self.coerce(key.clone(), Type::Str, &call.arguments.args[1])?;
            return Ok(self.implementation_hasattr(receiver.clone(), key));
        }
        // A fixed class answers for its own fields: one that `__init__` is not
        // proved to assign has a presence word, every other one is always set.
        if name == "hasattr"
            && let [receiver, key] = args.as_slice()
            && let Type::Class(class) = receiver.ty
            && let ExprKind::Str(member) = &key.kind
            && Self::stored_place(receiver)
            && call.arguments.keywords.is_empty()
            && self.unshadowed_builtin(&call.func, name)
            && let Some((field, _)) = self.declared_field(class, member)
        {
            return Ok(match self.types.field_presence(class, field) {
                Some((presence, _)) => Expr {
                    ty: Type::Bool,
                    kind: ExprKind::Field(Box::new(receiver.clone()), presence),
                },
                None => Expr::boolean(true),
            });
        }
        // `getattr` by a constant name on a fixed class reads the field. A default
        // answers only for a field that `__init__` may leave unset. Generated
        // initializers keep their own rule below.
        if name == "getattr"
            && let [receiver, key, rest @ ..] = args.as_slice()
            && rest.len() <= 1
            && let Type::Class(class) = receiver.ty
            && let ExprKind::Str(member) = &key.kind
            && Self::stored_place(receiver)
            && call.arguments.keywords.is_empty()
            && !self.graph.strict()
            && !self.classes.declarations.definitions[class].generated_initializer
            && self.unshadowed_builtin(&call.func, name)
            && let Some((field, ty)) = self.declared_field(class, member)
        {
            let read = Expr {
                ty,
                kind: ExprKind::Field(Box::new(receiver.clone()), field),
            };
            match (rest.first(), self.types.field_presence(class, field)) {
                (None, _) => return Ok(read),
                // The default is an argument: it is evaluated before the lookup.
                (Some(default), None) => {
                    let held = self.hidden(default.ty);
                    return Ok(Expr::scope(
                        vec![Statement::Assign(held, default.clone())],
                        read,
                        vec![held],
                    ));
                }
                (Some(default), Some((presence, _))) if default.ty == ty => {
                    let held = self.hidden(ty);
                    let bound = Expr {
                        ty: Type::Bool,
                        kind: ExprKind::Field(Box::new(receiver.clone()), presence),
                    };
                    return Ok(Expr::scope(
                        vec![Statement::Assign(held, default.clone())],
                        Expr {
                            ty,
                            kind: ExprKind::Conditional(
                                Box::new(bound),
                                Box::new(read),
                                Box::new(self.local(held)),
                            ),
                        },
                        vec![held],
                    ));
                }
                // A default of another type would make the result a union.
                _ => {}
            }
        }
        if matches!(
            (name, args.len()),
            ("getattr", 2 | 3) | ("hasattr" | "delattr", 2) | ("setattr", 3)
        ) && self.unshadowed_builtin(&call.func, name)
            && matches!(args[0].ty, Type::Coroutine(_))
            && matches!(&args[1].kind, ExprKind::Str(member) if member == "cr_origin")
        {
            self.reject_builtin_keywords(call)?;
            return Err(self.object_builtin_error("coroutine.cr_origin", call));
        }
        if self.unshadowed_builtin(&call.func, "getattr")
            && let [receiver, attribute] | [receiver, attribute, _] = args.as_slice()
            && let ExprKind::Str(member) = &attribute.kind
            && (calendar::boxed_date_arithmetic(receiver.ty, member)
                || calendar::date_isoformat(receiver.ty, member)
                || (args.len() == 2 && calendar::boxed_comparison(receiver.ty, member)))
        {
            return Err(self.object_runtime_export("datetime instance member", call));
        }
        if matches!(name, "getattr" | "hasattr" | "vars")
            && args.first().is_some_and(|arg| arg.ty == Type::NativeModule)
            && self.resolve(&call.func).is_none()
            && !self.names.contains_key(name)
        {
            return self.errno_builtin(name, call, &args);
        }
        if name == "getattr"
            && self.unshadowed_builtin(&call.func, name)
            && let Some(value) = self.finite_field_getattr(&args, call, field_names)?
        {
            return Ok(value);
        }
        if matches!(name, "vars" | "hasattr" | "getattr")
            && self.unshadowed_builtin(&call.func, name)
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
        if name == "repr"
            && args.len() == 1
            && matches!(args[0].ty, Type::Class(_) | Type::RecordUnion(_))
        {
            return self.record_repr(args.into_iter().next().unwrap(), call);
        }
        if matches!(name, "print" | "repr")
            && let [value] = args.as_slice()
            && let Some(text) = self.structured_display(name, value, call)?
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
            && self.mock_call_record(value.ty)
        {
            return Err(self.object_runtime_export("unittest.mock call tuple", call));
        }
        if name == "len"
            && let [value] = args.as_slice()
            && self.mapping_class(value.ty).is_some()
        {
            return self.mapping_length(value.clone(), call);
        }
        if name == "len" && matches!(args.as_slice(), [m] if m.ty == Type::ReadOnlyObjectMapping) {
            return Ok(Expr {
                ty: Type::Int,
                kind: ExprKind::Builtin(Builtin::Len, args),
            });
        }
        if name == "len"
            && let ([source], [set]) = (call.arguments.args.as_ref(), args.as_slice())
            && let Some(length) = self.short_set_len(source, set)
        {
            return Ok(length);
        }
        if name == "print"
            && args.len() > 1
            && call.arguments.keywords.is_empty()
            && self.registered.is_none()
            && let Some(printed) = self.print_mixed_operands(&mut args, call)?
        {
            return Ok(printed);
        }
        let (builtin, ty) = match name {
            "bytearray" if self.unshadowed_builtin(&call.func, "bytearray") => {
                if args.len() > 1
                    || !call.arguments.keywords.is_empty()
                    || args
                        .iter()
                        .any(|source| !matches!(source.ty, Type::Bytes | Type::ByteArray))
                {
                    return Err(self.object_builtin_error("bytearray", call));
                }
                // The scalar-default caller cache cannot replay object-provider eligibility.
                self.default_reads = None;
                self.graph.has_object_constructor_fallback.set(true);
                if let Some(source) = args.into_iter().next() {
                    return Ok(self.bytearray_copy(source));
                }
                return Ok(Expr {
                    ty: Type::ByteArray,
                    kind: ExprKind::Builtin(Builtin::ByteArrayNew, Vec::new()),
                });
            }
            "input" if args.is_empty() => (Builtin::Input, Type::Str),
            "input" if args.len() == 1 && self.unshadowed_builtin(&call.func, "input") => {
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
                    kind: ExprKind::Builtin(Builtin::Chr(self.module, call.range()), vec![integer]),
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
                    && let Type::Class(class) = operand.ty
                    && self.unshadowed_builtin(&call.func, "type") =>
            {
                return self.dispatch_record(class, operand.clone(), call, |checker, layout, _| {
                    Ok(checker.record_class_object(layout))
                });
            }
            "type"
                if let [value] = args.as_slice()
                    && self.has_plain_factory_metaclass(value.ty)
                    && self.unshadowed_builtin(&call.func, "type")
                    && registered::values::fixed_positional_arguments(call) =>
            {
                return Ok(
                    self.evaluated_receiver(Some(value.clone()), annotations::class_value("type"))
                );
            }
            "type"
                if args.len() == 1
                    && args[0].ty == Type::Hash
                    && self.unshadowed_builtin(&call.func, "type") =>
            {
                (Builtin::HashType, Type::BuiltinClass)
            }
            name @ ("type" | "id")
                if args.len() == 1
                    && self.types.is_url_split_result(args[0].ty)
                    && self.unshadowed_builtin(&call.func, name) =>
            {
                return Err(
                    self.scoped_builtin_error("urllib.parse.urlsplit result identity", call)
                );
            }
            "id" if args.len() == 1
                && args[0].ty == Type::Float
                && self.unshadowed_builtin(&call.func, "id") =>
            {
                return Err(self.scoped_builtin_error("float identity", call));
            }
            "id" if args.len() == 1
                && matches!(args[0].ty, Type::Hash | Type::VarTuple(_))
                && self.unshadowed_builtin(&call.func, "id") =>
            {
                (Builtin::PointerIdentity, Type::Int)
            }
            "id" if args.len() == 1
                && !self.names.contains_key("id")
                && self.resolve(&call.func).is_none()
                && matches!(args[0].ty, Type::Popen(..) | Type::ActivePopen) =>
            {
                (
                    Builtin::process(ir::ProcessOperation::PopenIdentity),
                    Type::Int,
                )
            }
            "int"
                if args.len() == 1
                    && matches!(args[0].ty, Type::Union(_))
                    && args[0].ty == self.types.string_or_int() =>
            {
                return Ok(self.integer_from_text_or_int(args.into_iter().next().unwrap(), call));
            }
            "int"
                if let [text, base] = args.as_slice()
                    && text.ty == Type::Str
                    && matches!(&base.kind, ExprKind::Int(n) if n == "16") =>
            {
                (
                    self.checked_builtin_call(Builtin::Int, call, &args),
                    Type::Int,
                )
            }
            "int"
                if args.len() == 1
                    && matches!(args[0].ty, Type::Int | Type::Float | Type::Bool | Type::Str) =>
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
                return Err(self.scoped_builtin_error("Decimal.__float__", call));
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
                    && let Some(item) = self.types.sequence_union_element(arg.ty) =>
            {
                let mut scope = calls::ArgumentScope::default();
                let source = scope.hold(self, args.pop().unwrap());
                return Ok(scope.finish(self.sequence_read(&source, item, None)));
            }
            "len" if args.len() == 1 && self.types.is_text_bytes_union(args[0].ty) => {
                (Builtin::Len, Type::Int)
            }
            "len"
                if args.len() == 1
                    && matches!(
                        args[0].ty,
                        Type::Native(
                            crate::netstd::NativeClass::IntArray
                                | crate::netstd::NativeClass::FloatArray
                        )
                    ) =>
            {
                (Builtin::Native("imre_net_array_len"), Type::Int)
            }
            "len" if args.len() == 1 && args[0].ty == Type::Context => {
                (Builtin::ContextVar(ir::ContextOperation::Len), Type::Int)
            }
            "len"
                if args.len() == 1
                    && matches!(
                        args[0].ty,
                        Type::JsonRoot | Type::JsonValue | Type::JsonObject
                    ) =>
            {
                (Builtin::JsonLen, Type::Int)
            }
            "len"
                if args.len() == 1
                    && matches!(
                        args[0].ty,
                        Type::Str
                            | Type::Bytes
                            | Type::ByteArray
                            | Type::StringIterable
                            | Type::ListInt
                            | Type::List(_)
                            | Type::Dict(_)
                            | Type::Set(_)
                            | Type::Deque(_)
                            | Type::FrozenStrings
                            | Type::StringKeys
                            | Type::CodecInfo
                            | Type::Tuple(_)
                            | Type::VarTuple(_)
                    ) =>
            {
                (Builtin::Len, Type::Int)
            }
            "print"
                if !args.is_empty()
                    && (args.len() == 1 || call.arguments.keywords.is_empty())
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
                            || matches!(
                                arg.ty,
                                Type::ObjectValue
                                    | Type::Exception
                                    | Type::NamedException(_)
                                    | Type::ImportException
                                    | Type::TimeoutExpired
                            )
                            || self.types.payload(arg.ty) == Some(Type::Exception)
                            || matches!(arg.ty, Type::IntEnum(_))
                            || arg.ty == Type::ByteArray
                                && !self.graph.modules[self.module].initializer_only
                            || (args.len() > 1
                                && self.types.element(arg.ty).is_some_and(|element| {
                                    scalar(element) || matches!(element, Type::IntEnum(_))
                                }))
                            || (args.len() > 1
                                && self.types.is_plain_tuple(arg.ty)
                                && self
                                    .types
                                    .fields(arg.ty)
                                    .is_some_and(|fields| fields.into_iter().all(scalar)))
                            || self
                                .types
                                .members(arg.ty)
                                .is_some_and(|members| members.into_iter().all(scalar))
                    }) =>
            {
                // The writer takes concrete byte-sized kinds. Box a nullable word without
                // formatting it, so later arguments run before the writer calls __str__.
                args = args
                    .into_iter()
                    .map(|value| {
                        // An IntEnum member prints as its integer text.
                        if matches!(value.ty, Type::IntEnum(_)) {
                            Ok(Expr {
                                ty: Type::Str,
                                kind: ExprKind::Builtin(Builtin::StrEnumValue, vec![value]),
                            })
                        } else if value.ty == Type::ByteArray {
                            // The writer reads a bytearray as it is when it prints.
                            self.coerce(value, Type::Dyn, call)
                                .map(Self::dyn_object_view)
                        } else if matches!(value.ty, Type::Optional(_)) {
                            self.coerce(value, Type::ObjectValue, call)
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
                return Err(self.scoped_builtin_error("printing a bytearray", call));
            }
            "complex"
                if self.graph.command_startup.is_some()
                    && self.unshadowed_builtin(&call.func, "complex") =>
            {
                return Err(self.scoped_builtin_error("complex constructor", call));
            }
            "frozenset"
                if self.unshadowed_builtin(&call.func, name)
                    && let Some(frozen) = self.frozen_set_from(&args, call)? =>
            {
                return Ok(frozen);
            }
            "set" | "frozenset" if self.unshadowed_builtin(&call.func, name) => {
                return Err(self.object_builtin_error(name, call));
            }
            "exec" | "eval"
                if self.graph.session.is_stdlib_function(
                    self.module,
                    &call.func,
                    "builtins",
                    name,
                ) =>
            {
                return Err(self.classified_error(
                    Kind::ExecutionOperand(self.module),
                    call,
                    UNSUPPORTED_ARGUMENTS,
                ));
            }
            _ => return self.positional_builtin_fallback(call, name, args),
        };
        let value = Expr {
            ty,
            kind: ExprKind::Builtin(builtin, args),
        };
        self.record_named_call(call, &value);
        Ok(value)
    }

    /// Use the live builtin when the checked operands have no fixed operation.
    fn positional_builtin_fallback(
        &mut self,
        call: &ast::ExprCall,
        name: &str,
        args: Vec<Expr>,
    ) -> Result<Expr, String> {
        if (imre_ast::providers::BUILTIN_FUNCTIONS.contains(&name)
            || imre_ast::providers::BUILTIN_TYPES.contains(&name))
            && self.unshadowed_builtin(&call.func, name)
            && registered::values::fixed_positional_arguments(call)
            && ((matches!(name, "type" | "str") && args.len() == 1)
                || (name == "memoryview"
                    && args.len() == 1
                    && matches!(args[0].ty, Type::Bytes | Type::ByteArray))
                || args.iter().any(|value| {
                    self.types.stores_python_object(value.ty)
                        || name == "print"
                            && self.types.element(value.ty) == Some(Type::ObjectValue)
                }))
        {
            if self.placing_module_call(call) {
                // The argument operations are already in the checked tail. Insert the callee
                // before them the same way as for any other written Python invocation.
                let value = registered::values::name_call(call, name, args);
                self.fixed_sites.as_mut().unwrap().invoked(call, &value);
                return Ok(value);
            }
            Ok(self.registered_builtin_call(call, name, args))
        } else {
            if let Some(value) = self.dyn_attribute_builtin(call, name, &args)? {
                return Ok(value);
            }
            Err(error(
                self.source,
                call,
                "unknown function or unsupported builtin arguments",
            ))
        }
    }

    /// Only a written, unshadowed bare name can use its module binding for the placed call.
    fn placed_call_name<'call>(&self, call: &'call ast::ExprCall) -> Option<&'call ast::ExprName> {
        let name = call.func.as_name_expr()?;
        (self.fixed_sites.is_some()
            && self.namespace.is_none()
            && !self.names.contains_key(name.id.as_str())
            && !ruff_python_stdlib::identifiers::is_mangled_private(name.id.as_str())
            && call.start() == name.start()
            && self
                .graph
                .session
                .operand_types(self.module)
                .is_original_operand(&call.func))
        .then_some(name)
    }

    /// Bind a fixed positional call at its written module member or global name.
    fn record_positional_call(&mut self, call: &ast::ExprCall, value: &Expr) {
        if let Some(sites) = &mut self.fixed_sites
            && self.namespace.is_none()
            && let Some(field) = call.func.as_attribute_expr()
            && let Some(module) = field.value.as_name_expr()
            && !self.names.contains_key(module.id.as_str())
            && !ruff_python_stdlib::identifiers::is_mangled_private(module.id.as_str())
        {
            sites.positional_call(call, value, || {
                let source = self.graph.modules[self.module]
                    .registered_values(&self.graph.session)
                    .operands(self.source, self.graph.python_optimization());
                source.imported_call(module, call, self.graph.session.operand_types(self.module))
            });
        } else {
            self.record_named_call(call, value);
        }
    }

    /// Retain a written global lookup for the Python entry of a checked positional call.
    fn record_named_call(&mut self, call: &ast::ExprCall, value: &Expr) {
        if let Some(name) = self.placed_call_name(call)
            && let Some(sites) = &mut self.fixed_sites
        {
            sites.positional_call(call, value, || {
                Some(FixedAttribute::bound_call(
                    call,
                    registered::values::located_name(name),
                    Some(ir::RegisteredArguments::Positional),
                ))
            });
        }
    }

    /// Complete the checked arguments in the original positional and keyword order.
    fn bind_registered_builtin_call(
        &mut self,
        call: &ast::ExprCall,
        name: &str,
        mut args: Vec<Expr>,
    ) -> Result<Expr, String> {
        for argument in imre_ast::argument_values(&call.arguments).skip(args.len()) {
            args.push(self.expr(argument)?);
        }
        Ok(self.registered_builtin_call(call, name, args))
    }

    /// A fixed caller still checks the following operations before choosing its frame.
    fn require_builtin_scope(&self, name: &str, site: &impl Ranged) {
        if self.registered.is_none() && !self.globals.registered_initializers {
            self.unrepresented
                .borrow_mut()
                .get_or_insert_with(|| self.scoped_builtin_error(name, site));
        }
    }

    fn registered_builtin_call(&self, call: &ast::ExprCall, name: &str, args: Vec<Expr>) -> Expr {
        self.require_builtin_scope(name, call);
        self.discarded_call(Type::PythonObject)
            .unwrap_or_else(|| registered::values::name_call(call, name, args))
    }

    /// Text uses UTF-8 and defaults to reading; explicit modes stay literal.
    fn open(&mut self, call: &ast::ExprCall, gzip: bool) -> Result<Expr, String> {
        let args = &call.arguments;
        if gzip
            && let Some(ast::Expr::StringLiteral(mode)) = args.find_argument_value("mode", 1)
            && matches!(
                mode.value.to_str(),
                "w" | "wb" | "wt" | "a" | "ab" | "at" | "x" | "xb" | "xt"
            )
        {
            return Err(self.scoped_builtin_error("gzip.open", call));
        }
        // Sealed file handles close on drop without running Python's warning machinery.
        if !gzip
            && self
                .graph
                .command_startup
                .as_ref()
                .is_some_and(|(flags, _)| flags.has_warning_options)
        {
            return Err(self.object_builtin_error("open with startup warning filters", call));
        }
        if !gzip && args.find_argument_value("opener", 7).is_some() {
            return Err(self.object_builtin_error("open with opener", call));
        }
        let mut checked_path = None;
        // The typed BinaryIO ABI carries neither raw write results nor a buffer size.
        if !gzip
            && args.len() == 3
            && let Some(path) = args.find_argument_value("file", 0)
            && let Some(ast::Expr::StringLiteral(mode)) = args.find_argument_value("mode", 1)
            && let Some(size) = args.find_argument_value("buffering", 2)
            && paths::is_raw_binary_mode(mode.value.to_str())
            && (matches!(mode.value.to_str(), "wb" | "bw" | "ab" | "ba" | "xb" | "bx")
                || matches!(size, ast::Expr::NumberLiteral(size) if matches!(&size.value, ast::Number::Int(n) if n.as_i64() == Some(0))))
        {
            let value = self.expr(path)?;
            if value.ty == Type::Str {
                return Err(self.object_builtin_error("binary open with buffering", call));
            }
            checked_path = Some(value);
        }
        if !gzip
            && let Some(ast::Expr::StringLiteral(mode)) = args.find_argument_value("mode", 1)
            && paths::is_update_mode(mode.value.to_str())
            && paths::has_open_arguments(args)
            && let Some(path) = args.find_argument_value("file", 0)
        {
            let value = match checked_path.take() {
                Some(value) => value,
                None => self.expr(path)?,
            };
            if matches!(
                value.ty,
                Type::Str | Type::Bytes | Type::Path | Type::PurePath(_)
            ) || (mode.value.to_str().contains('b') && value.ty == Type::Int)
            {
                return Err(self.scoped_builtin_error("buffered update open", call));
            }
            checked_path = Some(value);
        }
        if !gzip
            && let Some(mode) = args.find_argument_value("mode", 1)
            && !mode.is_string_literal_expr()
            && args.find_argument_value("file", 0).is_some()
            && paths::has_open_arguments(args)
        {
            let message = if mode.is_literal_expr() {
                "open mode must be a string"
            } else {
                "fixed-layout open requires a literal string mode to select its stream type. Use 'from io import open' for string modes selected at runtime"
            };
            return Err(error(self.source, mode, message));
        }
        let (path, mode) = match call.arguments.args.as_ref() {
            [path] if !gzip => (path, "r"),
            [path, ast::Expr::StringLiteral(mode)] => {
                check_string(mode, self.source)?;
                (path, mode.value.to_str())
            }
            _ => {
                return Err(error(
                    self.source,
                    call,
                    "open requires a path and a literal supported text or binary mode",
                ));
            }
        };
        let value = match checked_path {
            Some(value) => value,
            None => self.expr(path)?,
        };
        let boxed = !gzip && value.ty == Type::PythonObject;
        let path = if boxed {
            value
        } else {
            self.path_text(value, path)?
        };
        let (ty, mut builtin) = match (gzip, mode) {
            (true, "rt") => (Type::TextIO, Builtin::GzipOpen),
            (true, "rb") => (Type::BinaryIO, Builtin::GzipOpen),
            (true, _) => {
                return Err(error(
                    self.source,
                    call,
                    "gzip.open supports literal 'rb' or 'rt' mode",
                ));
            }
            (false, mode) => paths::file_open_mode(mode).ok_or_else(|| {
                error(
                    self.source,
                    call,
                    "open supports literal 'r', 'w', 'rb', 'wb', 'ab', or 'xb' mode",
                )
            })?,
        };
        let mut args = vec![path];
        if boxed && let Some(mode) = call.arguments.args.get(1) {
            args.push(self.expr(mode)?);
        }
        if ty == Type::BinaryIO {
            self.reject_builtin_keywords(call)?;
        } else if gzip {
            self.utf8_encoding(call)?;
        } else {
            let (mut encoding, mut newline) = (false, false);
            for keyword in &call.arguments.keywords {
                match keyword.arg.as_deref() {
                    Some("encoding") if !encoding => {
                        let value = &keyword.value;
                        if !self.literal_encoding_matches(value, is_utf8_codec)? {
                            let message = if value.is_literal_expr()
                                && !value.is_string_literal_expr()
                                && !matches!(value, ast::Expr::NoneLiteral(_))
                            {
                                "open encoding must be a string or None"
                            } else {
                                "fixed-layout open requires encoding='utf-8'. Use 'from io import open' to pass another string encoding or None"
                            };
                            return Err(error(self.source, value, message));
                        }
                        args.push(self.expr(&keyword.value)?);
                        encoding = true;
                    }
                    Some("newline") if !newline => {
                        builtin = self.text_newline(&keyword.value, builtin)?;
                        if boxed {
                            args.push(self.expr(&keyword.value)?);
                        }
                        newline = true;
                    }
                    _ => {
                        return Err(error(
                            self.source,
                            keyword,
                            "unexpected or repeated text open keyword",
                        ));
                    }
                }
            }
        }
        if boxed {
            // Keep the written callable, argument layout, and boxed stream in the
            // same checked call that the registered frame will consume.
            return self.call_import_with_operands(call, args);
        }
        Ok(Expr {
            ty,
            kind: ExprKind::Builtin(builtin, args),
        })
    }

    /// POSIX writers already preserve newlines. Readers must retain CR and
    /// CRLF while still recognizing each as a physical line terminator.
    fn text_newline(&self, value: &ast::Expr, builtin: Builtin) -> Result<Builtin, String> {
        if !matches!(builtin, Builtin::TextOpen(_)) {
            return Err(error(
                self.source,
                value,
                "binary open does not accept newline",
            ));
        }
        match value {
            ast::Expr::NoneLiteral(_) => Ok(builtin),
            ast::Expr::StringLiteral(s) if s.value.to_str().is_empty() => {
                Ok(if matches!(builtin, Builtin::TextOpen(0)) {
                    Builtin::TextOpen(4)
                } else {
                    builtin
                })
            }
            _ => Err(error(
                self.source,
                value,
                "expected newline=None or an empty literal string",
            )),
        }
    }

    /// Validate an explicit encoding for native text I/O.
    fn utf8_encoding(&self, call: &ast::ExprCall) -> Result<(), String> {
        let [encoding] = call.arguments.keywords.as_ref() else {
            return Err(error(
                self.source,
                call,
                "text file I/O requires encoding='utf-8'",
            ));
        };
        // The sealed gzip ABI supplies its own encoding spelling.
        self.utf8_encoding_keyword(encoding, |name| name == "utf-8")
    }

    fn utf8_encoding_keyword(
        &self,
        encoding: &ast::Keyword,
        accepts: fn(&str) -> bool,
    ) -> Result<(), String> {
        if encoding
            .arg
            .as_ref()
            .is_none_or(|name| name.as_str() != "encoding")
        {
            return Err(error(
                self.source,
                encoding,
                "text file I/O accepts only encoding='utf-8'",
            ));
        }
        if !self.literal_encoding_matches(&encoding.value, accepts)? {
            return Err(error(
                self.source,
                encoding,
                "encoding must be the literal 'utf-8'",
            ));
        }
        Ok(())
    }

    fn literal_encoding_matches(
        &self,
        value: &ast::Expr,
        accepts: fn(&str) -> bool,
    ) -> Result<bool, String> {
        let ast::Expr::StringLiteral(literal) = value else {
            return Ok(false);
        };
        check_string(literal, self.source)?;
        Ok(accepts(literal.value.to_str()))
    }
}

/// Returns the names initialized by a suite of literal assignments. Each RHS
/// is independent of local bindings in either arm, including assignment order.
fn literal_binding_names(suite: &[ast::Stmt]) -> Option<std::collections::HashSet<&str>> {
    suite
        .iter()
        .map(|stmt| {
            let ast::Stmt::Assign(assign) = stmt else {
                return None;
            };
            let [ast::Expr::Name(name)] = assign.targets.as_slice() else {
                return None;
            };
            assign.value.is_literal_expr().then_some(name.id.as_str())
        })
        .collect()
}

#[cfg(test)]
mod tests {
    #[test]
    fn an_active_source_check_keeps_the_original_optional_match_fallback() {
        use crate::modules::SourceGraph;

        let directory = tempfile::tempdir().unwrap();
        let entry = directory.path().join("example.py");
        let source = r#"import re

def get_indent(line: str) -> str:
    return re.match(r"^\s*", line).group()

print(get_indent("  source"))
"#;
        std::fs::write(&entry, source).unwrap();
        let mut graph = SourceGraph::load(&entry, Some(directory.path()), &[]).unwrap();
        graph.registered_startup = true;
        graph.session.use_registered_body_rules();
        let _ = super::lower_current(&graph, None, None, true, None);
    }

    #[test]
    fn named_startup_retains_only_unresolved_generators_after_a_source_error() {
        use crate::modules::SourceGraph;
        use ruff_text_size::TextSize;

        let source = concat!(
            "status: int = True\n",
            "def stream(value):\n    yield value\n",
            "def ordinary(value):\n    return value\n",
        );
        let mut graph = SourceGraph::single(source).unwrap();
        graph.registered_startup = true;
        graph.session.use_registered_body_rules();
        let report = super::lower_with_caller_cache(&mut graph, None)
            .err()
            .expect("the declared int must reject bool");
        assert!(report.to_string().contains("expected int, got bool"));
        let start = |name: &str| TextSize::try_from(source.find(name).unwrap()).unwrap();
        assert!(graph.has_registered_function(graph.entry, start("def stream")));
        assert!(!graph.has_registered_function(graph.entry, start("def ordinary")));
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
    fn fixed_open_diagnostics_preserve_literal_errors() {
        use crate::modules::SourceGraph;

        for (source, expected) in [
            ("mode = 'r'\nopen('data', mode)", "literal string mode"),
            ("open('data', None)", "open mode must be a string"),
            ("open('data', encoding=None)", "from io import open"),
            (
                "open('data', encoding=1)",
                "open encoding must be a string or None",
            ),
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
    fn boxed_open_retains_the_original_callable_and_stream() {
        use crate::ir::{Builtin, ExprKind, Node, RegisteredArguments, RegisteredCallTarget, Type};
        use crate::modules::SourceGraph;
        use ruff_text_size::TextRange;

        for (import, written, positional, keywords) in [
            ("", "open(args.file)", 1, &[][..]),
            (
                "from builtins import open as selected\n",
                "selected(args.file, 'r', encoding='utf-8', newline='')",
                2,
                &["encoding", "newline"][..],
            ),
            ("import builtins\n", "builtins.open(args.file)", 1, &[][..]),
        ] {
            let source = format!(
                "import argparse\n{import}def options() -> argparse.Namespace:\n    parser = argparse.ArgumentParser()\n    parser.add_argument('file', type=str)\n    parser.add_argument('--benchmark', action='append')\n    return parser.parse_args()\ndef main():\n    args = options()\n    with {written} as f:\n        for line in f: print(line.rstrip())\nmain()\n"
            );
            let mut graph = SourceGraph::single(&source).unwrap();
            crate::checked_lower(&mut graph).unwrap();
            let (functions, _) = graph.take_registered_functions();
            let mut found = 0;
            for body in functions[&graph.entry].values() {
                crate::ir::walk_nodes(&body.function.body, &mut |node, _| {
                    let Node::Expression(value) = node else {
                        return;
                    };
                    let ExprKind::Invoke { callable, args } = &value.kind else {
                        return;
                    };
                    let Some(site) = value.python_call() else {
                        return;
                    };
                    if &source[site.range] != written {
                        return;
                    }
                    found += 1;
                    assert_eq!(value.ty, Type::PythonObject, "{written} stream");
                    assert_eq!(callable.ty, Type::PythonObject, "{written} callable");
                    assert!(
                        matches!(site.target, RegisteredCallTarget::Callable { .. }),
                        "{written}"
                    );
                    let target = &source[TextRange::new(site.range.start(), site.target.end())];
                    assert_eq!(target, written.split_once('(').unwrap().0);
                    match &callable.without_location().kind {
                        ExprKind::Builtin(Builtin::RegisteredName(name), _) => {
                            assert_eq!(name.as_str(), target)
                        }
                        ExprKind::Builtin(Builtin::RegisteredAttribute { name, .. }, _) => {
                            assert_eq!(name.as_str(), target.rsplit('.').next().unwrap());
                        }
                        _ => panic!("{written}: original callable was not retained"),
                    }
                    assert_eq!(args.values.len(), positional + keywords.len(), "{written}");
                    assert_eq!(args.values[0].ty, Type::PythonObject, "{written} path");
                    match &site.arguments {
                        RegisteredArguments::Positional => {
                            assert!(keywords.is_empty(), "{written}")
                        }
                        RegisteredArguments::Keywords {
                            positional: actual,
                            names,
                        } => {
                            assert_eq!(*actual, positional, "{written}");
                            assert!(
                                names
                                    .iter()
                                    .map(|name| name.as_str())
                                    .eq(keywords.iter().copied()),
                                "{written}"
                            );
                        }
                        _ => panic!("{written}: unexpected argument layout"),
                    }
                });
            }
            assert_eq!(found, 1, "{written}");
        }
        assert!(
            crate::check("open([1])\n")
                .unwrap_err()
                .contains("a filesystem path requires str or pathlib.Path")
        );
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
            "manager.value",
            "manager[0]",
            "lambda item: item + manager",
            "lambda item=None, *args, **kwargs: (item, args, kwargs)",
        ] {
            let source = format!(
                "def check(manager):\n    earlier = {earlier}\n    items: list[int] = [3]\n    items.append(True)\ndef produce():\n    return set()\ncheck(produce())\n"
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
    fn a_python_context_still_checks_its_body_and_successors() {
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
                "def check(manager):\n    with manager as stream:\n{body}def get_context():\n    return set()\ncheck(get_context())\n"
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
        assert!(graph.needs_object_runtime.get());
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
    fn typing_mapping_alias_checks_without_boxed_lowering() {
        crate::check(include_str!(
            "../../../tests/fixtures/classes/mapping_alias.py"
        ))
        .unwrap();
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
    fn literal_membership_filters_only_the_guarded_split() {
        let llvm = crate::compile(
            include_str!("../../../tests/fixtures/iterator_pipelines/split_matches.py"),
            &crate::CompileOptions::default(),
        )
        .unwrap();
        assert_eq!(
            llvm.matches("call ptr @imre_str_matching_split_iter(")
                .count(),
            1
        );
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
    fn class_fields_can_refer_back_to_their_own_class() {
        for source in [
            "class Node:\n    next: \"Node | None\"\n    def __init__(self) -> None:\n        self.next = None\nnode = Node()\nnode.next = node\nprint(node.next is node)\n",
            "class Node:\n    parent: \"Node | None\"\n    children: list[\"Node\"]\n    def __init__(self, parent: \"Node | None\") -> None:\n        self.parent = parent\n        self.children = []\nroot = Node(None)\nroot.children.append(Node(root))\nprint(len(root.children))\n",
            "class Left:\n    right: \"Right | None\"\n    def __init__(self) -> None:\n        self.right = None\nclass Right:\n    left: Left\n    def __init__(self, left: Left) -> None:\n        self.left = left\nleft = Left()\nleft.right = Right(left)\nprint(left.right is not None)\n",
            "class Node:\n    edges: dict[str, \"Node\"]\n    pair: tuple[\"Node | None\", int]\n    def __init__(self) -> None:\n        self.edges = {}\n        self.pair = (None, 0)\nnode = Node()\nnode.edges[\"self\"] = node\nprint(len(node.edges))\n",
        ] {
            let llvm = crate::compile(source, &crate::CompileOptions::default())
                .unwrap_or_else(|error| panic!("{source}\n{error:?}"));
            assert!(llvm.contains("@layout_class_"), "{source}");
        }
    }

    #[test]
    fn long_chains_of_self_referential_classes_compile() {
        // Each class stores the next one and the last closes the ring.
        let count = 400;
        let mut source = String::new();
        for id in 0..count {
            let next = (id + 1) % count;
            source.push_str(&format!(
                "class C{id}:\n    next: \"C{next} | None\"\n    def __init__(self) -> None:\n        self.next = None\n"
            ));
        }
        source.push_str("first = C0()\nprint(first.next is None)\n");
        crate::compile(&source, &crate::CompileOptions::default()).unwrap();
    }
}
