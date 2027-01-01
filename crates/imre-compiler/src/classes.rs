//! Collects fixed class shapes before nominal type resolution and executable lowering.

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use ruff_db::parsed::ParsedModuleRef;
use ruff_python_ast as ast;
use ruff_python_ast::visitor::{Visitor, walk_expr};
use ruff_text_size::{Ranged, TextRange};
use ty_python_core::ast_node_ref::AstNodeRef;

use crate::frontend::phase::Report;
use crate::ir::Type;
use crate::modules::{
    Binding, DefinitionId, Intrinsic, IntrinsicModule, SourceGraph, SourceModule,
};

mod captures;
mod constants;
mod dataclasses;
mod enums;
mod exception_forwarders;
mod exceptions;
mod inheritance;
mod init_children;
mod init_hooks;
mod init_mappings;
mod record_hash;
mod text_streams;
pub(crate) use constants::ClassValue;
pub(crate) use dataclasses::{
    ContainerFactory, DataclassOptions, FieldDefault, options as dataclass_options,
};
pub(crate) use exception_forwarders::{ForwardingInitializer, mangle_fields, private_field};
pub(crate) use exceptions::explicit_message_initializer;
pub(crate) use inheritance::{
    attribute_delegate, direct_base_init, resolved_super_init, super_init, super_method,
};
use init_hooks::ReadMode;

pub(crate) const EXCEPTION_ARGS_SLOT: &str = "<exception arguments>";
pub(crate) const TEXT_WRAPPER_SLOT: &str = "<text wrapper>";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MethodKind {
    Instance,
    Property,
    PropertySetter,
    Class,
    Static,
}

/// A physical method pins its indexed parse, including when a placed frame outlives the graph.
#[derive(Clone)]
pub(crate) enum MethodSource {
    Parsed(ParsedModuleRef, AstNodeRef<ast::StmtFunctionDef>),
    Owned(Arc<ast::StmtFunctionDef>),
}

impl MethodSource {
    pub(crate) fn make_mut(&mut self) -> &mut ast::StmtFunctionDef {
        if let Self::Parsed(parsed, node) = self {
            *self = Self::Owned(Arc::new(node.node(parsed).clone()));
        }
        let Self::Owned(function) = self else {
            unreachable!()
        };
        Arc::make_mut(function)
    }
}

impl std::ops::Deref for MethodSource {
    type Target = ast::StmtFunctionDef;

    fn deref(&self) -> &Self::Target {
        match self {
            Self::Parsed(parsed, node) => node.node(parsed),
            Self::Owned(function) => function,
        }
    }
}

/// A class can bind the same function under its method name and a property name.
#[derive(Clone)]
pub(crate) struct ClassMethod {
    pub(crate) name: ast::Identifier,
    pub(crate) function: MethodSource,
}

impl ruff_text_size::Ranged for ClassMethod {
    fn range(&self) -> ruff_text_size::TextRange {
        self.function.range
    }
}

impl From<ast::StmtFunctionDef> for ClassMethod {
    fn from(function: ast::StmtFunctionDef) -> Self {
        Self {
            name: function.name.clone(),
            function: MethodSource::Owned(Arc::new(function)),
        }
    }
}

impl std::ops::Deref for ClassMethod {
    type Target = ast::StmtFunctionDef;

    fn deref(&self) -> &Self::Target {
        &self.function
    }
}

pub(crate) struct Classes<'syntax> {
    pub(crate) definitions: Vec<Class<'syntax>>,
    /// Data members only need rebindable storage when some source writes that attribute.
    pub(crate) attribute_writes: HashMap<String, HashSet<Type>>,
    pub(crate) written_class_docs: HashSet<DefinitionId>,
    pub(crate) exceptions: HashMap<DefinitionId, u32>,
    pub(crate) exception_declarations: Vec<crate::types::NamedException>,
    pub(crate) ids: HashMap<DefinitionId, usize>,
    pub(crate) tuples: HashMap<usize, TupleLayout>,
}

pub(crate) struct TupleLayout {
    pub(crate) ty: Type,
    pub(crate) defaults: Vec<Option<crate::ir::Expr>>,
}

#[derive(Clone)]
pub(crate) enum ExceptionAlias {
    Builtin { kind: u32, name: String },
    Named(DefinitionId),
}

/// Arguments to a sealed unittest class decorator, evaluated by the module initializer.
pub(crate) struct SkipDecorator {
    pub(crate) unless: bool,
    pub(crate) condition: ast::Expr,
    pub(crate) reason: ast::Expr,
}

/// The checked receiver of getattr inside a missing-member fallback.
pub(crate) enum AttributeDelegate<Field = usize> {
    Field(Field),
    Method(String),
}

pub(crate) fn stream_member(name: &str) -> bool {
    matches!(
        name,
        "buffer"
            | "encoding"
            | "errors"
            | "closed"
            | "line_buffering"
            | "write_through"
            | "read"
            | "readline"
            | "readlines"
            | "write"
            | "writelines"
            | "readable"
            | "writable"
            | "seekable"
            | "isatty"
            | "fileno"
            | "flush"
            | "close"
            | "detach"
            | "read1"
            | "getvalue"
            | "seek"
            | "tell"
    )
}

/// For a direct equality comparison, a mismatch can fall back to identity
/// only when both slots decline operands of a different exact class.
/// The call path proves the matching class before entering the remaining body.
pub(crate) fn equality_class_guard(
    graph: &SourceGraph,
    module: usize,
    method: &ast::StmtFunctionDef,
) -> Option<(usize, TextRange)> {
    if method.name.as_str() != "__eq__" || method.parameters.len() != 2 {
        return None;
    }
    let index = usize::from(matches!(method.body.first(),
        Some(ast::Stmt::Expr(doc)) if doc.value.is_string_literal_expr()));
    let ast::Stmt::If(branch) = method.body.get(index)? else {
        return None;
    };
    let ast::Expr::Compare(test) = branch.test.as_ref() else {
        return None;
    };
    let [ast::Stmt::Return(decline)] = branch.body.as_slice() else {
        return None;
    };
    if method.body.len() <= index + 1
        || !branch.elif_else_clauses.is_empty()
        || !graph.reads_builtin(module, decline.value.as_deref()?, "NotImplemented")
        || !matches!(test.ops.as_ref(), [ast::CmpOp::IsNot])
        || !test
            .operands
            .iter()
            .zip(method.parameters.iter_non_variadic_params())
            .all(|(arg, param)| {
                matches!(arg, ast::Expr::Attribute(a) if a.attr.as_str() == "__class__"
                && matches!(a.value.as_ref(), ast::Expr::Name(n) if n.id == param.name().as_str()))
            })
        || method.parameters.args.len() + method.parameters.posonlyargs.len() != 2
    {
        return None;
    }
    Some((index, decline.value.as_deref()?.range()))
}

/// A typed operator can discard a leading NotImplemented branch only
/// when every admissible second operand is an instance of its defining
/// class. This does not justify an identity fallback on mixed layouts.
pub(crate) fn nominal_decline(
    graph: &SourceGraph,
    owner: DefinitionId,
    method: &ast::StmtFunctionDef,
) -> Option<(usize, TextRange)> {
    let index = usize::from(matches!(method.body.first(),
        Some(ast::Stmt::Expr(doc)) if doc.value.is_string_literal_expr()));
    let ast::Stmt::If(branch) = method.body.get(index)? else {
        return None;
    };
    let ast::Expr::UnaryOp(negated) = branch.test.as_ref() else {
        return None;
    };
    let check = negated.operand.as_call_expr()?;
    let [operand, target] = check.arguments.args.as_ref() else {
        return None;
    };
    let [ast::Stmt::Return(decline)] = branch.body.as_slice() else {
        return None;
    };
    let other = method.parameters.iter_non_variadic_params().nth(1)?;
    let kind = Binding::Definition(owner);
    let result = decline.value.as_deref()?;
    if method.body.len() <= index + 1
        || !branch.elif_else_clauses.is_empty()
        || negated.op != ast::UnaryOp::Not
        || !check.arguments.keywords.is_empty()
        || !graph.reads_builtin(owner.module, &check.func, "isinstance")
        || graph
            .session
            .operand_types(owner.module)
            .unconditional_parameter(operand)
            != Some(other.name().range())
        || !target.is_name_expr()
        || graph.resolve(owner.module, target) != Some(kind)
        || !graph.reads_builtin(owner.module, result, "NotImplemented")
    {
        return None;
    }
    Some((index, result.range()))
}

pub(crate) struct AllocationGuard {
    pub(crate) receiver: String,
    pub(crate) message: String,
}

pub(crate) struct Class<'syntax> {
    pub(crate) skip_decorators: Vec<SkipDecorator>,
    pub(crate) definition: DefinitionId,
    pub(crate) name: String,
    pub(crate) node: Cow<'syntax, ast::StmtClassDef>,
    pub(crate) fields: Vec<Field>,
    pub(crate) attribute_delegate: Option<AttributeDelegate>,
    pub(crate) methods: Vec<ClassMethod>,
    /// Field writes required of every override called during construction.
    pub(crate) init_hooks: init_hooks::Hooks,
    /// Immutable proof of which inferred fields may retain a bound method.
    pub(crate) callback_fields: HashSet<String>,
    /// Class attributes and methods read before the derived layout is complete.
    pub(crate) value_hooks: HashMap<String, init_hooks::ReadHook>,
    /// A base initializer that passes self to Python needs the entire derived layout ready.
    pub(crate) init_exposes_self: bool,
    /// The last required field may be a list of freshly constructed children
    /// which store their owner without observing it.
    pub(crate) fresh_child_list: Option<String>,
    /// Fields whose presence requires a runtime check. A constructor can
    /// publish a partial slotted instance before raising. An inherited
    /// initializer can leave a plain subclass annotation absent. A plain
    /// root can also declare an attribute it never writes.
    pub(crate) pending_slots: HashSet<String>,
    pub(crate) method_kinds: Vec<MethodKind>,
    /// Declaring class for the corresponding method's imports and lexical super.
    pub(crate) method_origins: Vec<DefinitionId>,
    /// The parent whose field layout and initializer the receiver inherits.
    pub(crate) storage_base: Option<usize>,
    /// This class owns a checked slot layout, including an empty
    /// extension of a fixed slotted parent.
    pub(crate) fixed_slots: bool,
    /// Every Python layer declares slots, with neither __dict__ nor
    /// __weakref__. Reusing a parent's layout alone does not imply this.
    pub(crate) slots_only: bool,
    /// Ancestors in Python method lookup order.
    pub(crate) bases: Vec<usize>,
    /// Concrete descriptors participate in field lookup even when their body is pruned.
    pub(crate) concrete_methods: HashSet<String>,
    pub(crate) abstract_methods: HashSet<String>,
    pub(crate) allocation_guard: Option<AllocationGuard>,
    pub(crate) abc: bool,
    /// This layout inherits the collections.abc.Mapping primitives and mixins.
    pub(crate) mapping: bool,
    /// Inherited contextlib default entry and abstract exit.
    pub(crate) context_manager: bool,
    /// A custom slot must agree with generated equality after field types resolve.
    pub(crate) custom_eq: Option<MethodSource>,
    /// Root selected by functools.total_ordering for missing comparisons.
    pub(crate) ordering_root: Option<ast::CmpOp>,
    pub(crate) toml_hash: bool,
    pub(crate) dataclass: Option<DataclassOptions>,
    pub(crate) enum_members: Option<enums::Members>,
    pub(crate) exception_aliases: HashMap<String, ExceptionAlias>,
    pub(crate) forwarder: Option<ForwardingInitializer>,
    /// Verified one-store initializer with inherited positional exception args.
    pub(crate) positional_payload: bool,
    pub(crate) static_bindings: HashMap<String, ClassValue>,
    /// Warning text on a verified variadic super call, keyed by method.
    pub(crate) deprecated_forwards: HashMap<String, String>,
    pub(crate) generated_initializer: bool,
    /// Index into `methods`, including the initializer itself.
    pub(crate) initializer: Option<usize>,
}

impl Class<'_> {
    pub(crate) fn can_instantiate(&self) -> bool {
        self.abstract_methods.is_empty() && self.allocation_guard.is_none()
    }

    pub(crate) fn text_wrapper(&self) -> bool {
        self.fields
            .first()
            .is_some_and(|field| field.name == TEXT_WRAPPER_SLOT)
    }

    pub(crate) fn is_uuid(&self, graph: &SourceGraph) -> bool {
        self.name == "UUID" && graph.modules[self.definition.module].is_bundled("uuid")
    }

    pub(crate) fn has_literal_hook(&self, name: &str) -> bool {
        self.init_hooks
            .get(name)
            .is_some_and(|hook| hook.writes.is_empty())
    }

    /// The ABI slot stays in the root layout when a subclass adds Python fields.
    pub(crate) fn exception_argument_slot(&self) -> usize {
        self.fields
            .iter()
            .position(|field| {
                matches!(
                    field.name.as_str(),
                    EXCEPTION_ARGS_SLOT | "<exception message>"
                )
            })
            .expect("exception storage owns an argument slot")
    }
}

#[derive(Clone)]
pub(crate) enum FieldType {
    Annotation(Box<ast::Expr>),
    /// Only this initializer target supplies the inferred field type.
    InitialStore(TextRange),
}

impl From<ast::Expr> for FieldType {
    fn from(annotation: ast::Expr) -> Self {
        Self::Annotation(Box::new(annotation))
    }
}

impl Ranged for FieldType {
    fn range(&self) -> TextRange {
        match self {
            Self::Annotation(expr) => expr.range(),
            Self::InitialStore(range) => *range,
        }
    }
}

#[derive(Clone)]
pub(crate) struct Field {
    pub(crate) module: usize,
    pub(crate) name: String,
    pub(crate) ty: FieldType,
    pub(crate) weak_proxy: bool,
    pub(crate) default: Option<FieldDefault>,
    pub(crate) kw_only: bool,
    pub(crate) repr: bool,
    pub(crate) compare: bool,
}

fn context_method(name: &str) -> bool {
    matches!(name, "__enter__" | "__exit__")
}

/// Dataclasses look up defaults on the class. Outside the reserved dunder
/// names, type.mro is the sole inherited attribute of an ordinary root class.
pub(crate) fn inherited_dataclass_default(name: &str, field: &ast::StmtAnnAssign) -> bool {
    name == "mro" && field.value.is_none()
}

fn abstract_declaration(method: &ast::StmtFunctionDef) -> bool {
    method.body.iter().all(|stmt| {
        matches!(stmt, ast::Stmt::Pass(_))
            || matches!(stmt, ast::Stmt::Expr(value) if matches!(&*value.value,
                ast::Expr::StringLiteral(_) | ast::Expr::EllipsisLiteral(_)))
    })
}

fn empty_slots(name: &str, value: &ast::Expr) -> bool {
    name == "__slots__" && matches!(value, ast::Expr::Tuple(t) if t.elts.is_empty())
}

/// Limit fixed slots to simple, unique public identifiers. Private-name
/// mangling, dictionary/weak-reference slots, and arbitrary iterables need
/// Python class construction and stay outside this representation.
fn literal_fixed_slots(value: &ClassValue) -> Option<&[String]> {
    let ClassValue::Strings {
        values,
        literal: true,
        ..
    } = value
    else {
        return None;
    };
    if values.is_empty() {
        return None;
    }
    let mut seen = HashSet::new();
    values
        .iter()
        .all(|name| public_slot(name) && seen.insert(name))
        .then_some(values)
}

fn public_slot(name: &str) -> bool {
    let mut bytes = name.bytes();
    !name.starts_with("__")
        && bytes
            .next()
            .is_some_and(|c| c.is_ascii_alphabetic() || c == b'_')
        && bytes.all(|c| c.is_ascii_alphanumeric() || c == b'_')
}

/// Does this ordinary record assignment install only literal metadata
/// or simple slot descriptors? Such an ancestor cannot expose overwritten
/// overload declarations. The class builder must still validate the
/// declaration and all collisions when constructing the parent.
pub(crate) fn literal_class_metadata(assign: &ast::StmtAssign) -> bool {
    let [ast::Expr::Name(target)] = assign.targets.as_slice() else {
        return false;
    };
    let name = target.id.as_str();
    if name == "__hash__" {
        return assign.value.is_none_literal_expr();
    }
    let ast::Expr::Tuple(tuple) = assign.value.as_ref() else {
        return false;
    };
    match name {
        "__match_args__" => tuple.elts.iter().all(ast::Expr::is_string_literal_expr),
        "__slots__" => tuple.elts.iter().all(
            |item| matches!(item, ast::Expr::StringLiteral(s) if public_slot(s.value.to_str())),
        ),
        _ => false,
    }
}

/// An unused root class can create its slot descriptors without instantiating
/// anything. A slot that conflicts with a method would raise at class creation.
pub(crate) fn inert_slots(class: &ast::StmtClassDef, assign: &ast::StmtAssign) -> bool {
    if class.arguments.is_some()
        || !class.decorator_list.is_empty()
        || !matches!(assign.targets.as_slice(), [ast::Expr::Name(n)] if n.id == "__slots__")
    {
        return false;
    }
    let items = match assign.value.as_ref() {
        ast::Expr::List(list) => &list.elts,
        ast::Expr::Tuple(tuple) => &tuple.elts,
        _ => return false,
    };
    let mut names = HashSet::new();
    items.iter().all(|item| {
        matches!(item, ast::Expr::StringLiteral(name)
            if public_slot(name.value.to_str()) && names.insert(name.value.to_str()))
    }) && class.body.iter().all(|stmt| match stmt {
        ast::Stmt::Expr(_) | ast::Stmt::Pass(_) => true,
        ast::Stmt::Assign(other) => other.start() == assign.start(),
        ast::Stmt::AnnAssign(annotation) => annotation.value.is_none(),
        ast::Stmt::FunctionDef(method) => !names.contains(
            private_field(class.name.as_str(), method.name.as_str())
                .as_deref()
                .unwrap_or(method.name.as_str()),
        ),
        _ => false,
    })
}

impl<'syntax> Classes<'syntax> {
    pub(crate) fn has_empty_slots(&self, child: usize) -> bool {
        std::iter::once(&child)
            .chain(&self.definitions[child].bases)
            .all(|&id| {
                self.definitions[id].node.body.iter().any(|statement| {
                    let ast::Stmt::Assign(a) = statement else { return false };
                    matches!(a.targets.as_slice(), [ast::Expr::Name(n)] if empty_slots(n.id.as_str(), &a.value))
                })
            })
    }

    pub(crate) fn subclass(&self, child: usize, parent: usize) -> bool {
        child == parent || self.definitions[child].bases.contains(&parent)
    }

    /// The entry module may need to execute class bodies even without module globals.
    pub(crate) fn has_class_values(&self, module: usize) -> bool {
        self.definitions.iter().any(|class| {
            class.definition.module == module && (self.written_class_docs.contains(&class.definition) || !class.skip_decorators.is_empty() || class.static_bindings.values().any(|value| {
                matches!(value, ClassValue::Runtime { .. })
                    || matches!(value, ClassValue::Strings { owner, .. } if *owner == class.definition)
            }))
        })
    }

    pub(crate) fn instance(&self, id: usize) -> Type {
        if let Some(tuple) = self.tuples.get(&id) {
            return tuple.ty;
        }
        if let Some(members) = &self.definitions[id].enum_members {
            if members.int_enum || members.http == Some(enums::HttpEnum::Status) {
                Type::IntEnum(id)
            } else if members.plain {
                Type::Enum(id)
            } else {
                Type::StrEnum(id)
            }
        } else {
            Type::Class(id)
        }
    }

    /// Assign every admitted declaration a fixed layout in module and source order.
    pub(crate) fn collect(graph: &'syntax SourceGraph) -> Result<Self, Report> {
        let observes_overloads = std::cell::LazyCell::new(|| graph.observes_overloads());
        let resolved = exceptions::collect(graph)?;
        let mut source_nodes = Vec::new();
        let mut tuples = HashMap::new();
        let mut ids = HashMap::new();
        for (module_id, module) in graph.modules.iter().enumerate() {
            for (statement, node) in module.parsed.syntax().body.iter().enumerate() {
                if let ast::Stmt::ClassDef(node) = node {
                    let definition = DefinitionId {
                        module: module_id,
                        statement,
                    };
                    if !graph.includes(definition)
                        || graph.dictionary_declaration(definition).is_some()
                        || (resolved.ids.contains_key(&definition)
                            && !resolved.layouts.contains(&definition))
                    {
                        continue;
                    }
                    if let Some((base, name)) = node
                        .arguments
                        .iter()
                        .flat_map(|args| &args.args)
                        .find_map(|base| {
                            if graph.session.is_known_class(
                                module_id,
                                base,
                                ty_python_semantic::types::KnownClass::Str,
                            ) {
                                return Some((base, "str subclasses"));
                            }
                            let Binding::Intrinsic(intrinsic) = graph.resolve(module_id, base)?
                            else {
                                return None;
                            };
                            Some((base, intrinsic.scoped_class_base()?))
                        })
                    {
                        return Err(module.diagnostic(base, &format!("unsupported native base ({name}). Store the value in a field instead")));
                    }
                    ids.insert(definition, source_nodes.len());
                    let mut record = Cow::Borrowed(node);
                    if !node.decorator_list.is_empty()
                        && node
                            .decorator_list
                            .iter()
                            .all(|d| graph.identity_decorator(module_id, d))
                    {
                        record.to_mut().decorator_list.clear();
                    }
                    if resolved.layouts.contains(&definition) {
                        // Exception inheritance is resolved above; only the additional fixed
                        // fields and methods take part in record layout and initialization.
                        if let Some(parent) = resolved.storage_parent.get(&definition) {
                            let arguments = record.to_mut().arguments.as_mut().unwrap();
                            let base = arguments
                                .args
                                .iter()
                                .find(|base| {
                                    graph.resolve(module_id, base)
                                        == Some(Binding::Definition(*parent))
                                })
                                .unwrap()
                                .clone();
                            arguments.args = std::iter::once(base).collect();
                        } else {
                            record.to_mut().arguments = None;
                        }
                    }
                    if !resolved.layouts.contains(&definition)
                        && let Some((base, companion)) =
                            graph.applied_generic_bases(module_id, node)
                    {
                        let args = record.to_mut().arguments.as_mut().unwrap();
                        args.args = std::iter::once(base).chain(companion).cloned().collect();
                    }
                    let generic = graph.generic_marker(module_id, node);
                    if let Some(marker) = generic {
                        let args = record.to_mut().arguments.as_mut().unwrap();
                        args.args = args
                            .args
                            .iter()
                            .enumerate()
                            .filter(|(index, _)| *index != marker)
                            .map(|(_, value)| value.clone())
                            .collect();
                    }
                    for (index, statement) in node.body.iter().enumerate() {
                        if graph.type_only_class_item(module_id, statement) {
                            // Preserve the source indices of later class defaults.
                            record.to_mut().body[index] = ast::Stmt::Pass(ast::StmtPass {
                                node_index: ast::AtomicNodeIndex::NONE,
                                range: statement.range(),
                            });
                            continue;
                        }
                        if generic.is_some()
                            && let ast::Stmt::If(guard) = statement
                            && guard.elif_else_clauses.is_empty()
                            && matches!(guard.body.as_slice(), [ast::Stmt::FunctionDef(_)])
                            && graph.version_pair(module_id, &guard.test) == Some(false)
                        {
                            record.to_mut().body[index] = ast::Stmt::Pass(ast::StmtPass {
                                node_index: ast::AtomicNodeIndex::NONE,
                                range: statement.range(),
                            });
                        }
                        if node.decorator_list.is_empty()
                            && matches!(statement, ast::Stmt::FunctionDef(f) if !f.decorator_list.is_empty())
                            && overwritten_overload(graph, module_id, &node.body[index..], true)
                            && crate::modules::plain_class_namespace(graph, module_id, node)
                            && !*observes_overloads
                        {
                            // Keep source ordinals stable for class-data initialization.
                            record.to_mut().body[index] = ast::Stmt::Pass(ast::StmtPass {
                                node_index: ast::AtomicNodeIndex::NONE,
                                range: statement.range(),
                            });
                        }
                        // A scalar default on a plain root, like a ClassVar,
                        // is initialized once in the class namespace. Never
                        // turn an inherited instance slot into a class binding.
                        if (record.decorator_list.is_empty()
                            || ordering_decorator(graph, module_id, node))
                            && let ast::Stmt::AnnAssign(field) = statement
                            && let Some(value) = &field.value
                            && (matches!(&*field.annotation, ast::Expr::Subscript(annotation)
                                if graph.resolve(module_id, &annotation.value)
                                    == Some(Binding::Intrinsic(Intrinsic::ClassVar))
                                    || (resolved.layouts.contains(&definition)
                                        && constants::exception_integer(graph, definition, index)
                                            .is_some()))
                                || constants::root_default(graph, module_id, node, generic, field))
                        {
                            record.to_mut().body[index] = ast::Stmt::Assign(ast::StmtAssign {
                                node_index: ast::AtomicNodeIndex::NONE,
                                range: field.range,
                                targets: vec![*field.target.clone()],
                                value: value.clone(),
                            });
                        }
                        // Inactive unittest skips with inert arguments return the
                        // original function.
                        if let ast::Stmt::FunctionDef(method) = statement
                            && !method.decorator_list.is_empty()
                            && method.decorator_list.iter().all(|decorator| {
                                identity_skip_decorator(graph, module_id, decorator)
                            })
                            && let ast::Stmt::FunctionDef(normalized) =
                                &mut record.to_mut().body[index]
                        {
                            normalized.decorator_list.clear();
                        }
                    }
                    let inline = inline_namedtuple(graph, module_id, node).is_some();
                    if inline
                        || node.arguments.as_ref().is_some_and(|args| {
                            matches!(args.args.as_ref(), [base] if graph.resolve(module_id, base)
                                == Some(Binding::Intrinsic(Intrinsic::TypedNamedTuple)))
                                && args.keywords.is_empty()
                        })
                    {
                        // Resolve descriptors here. Field layouts are immutable tuples,
                        // resolved after all nominal types have IDs.
                        let id = source_nodes.len();
                        tuples.insert(
                            id,
                            TupleLayout {
                                ty: Type::Class(id),
                                defaults: Vec::new(),
                            },
                        );
                        record.to_mut().arguments = None;
                        record.to_mut().body.retain(|stmt| {
                            !(matches!(stmt, ast::Stmt::AnnAssign(_))
                                || inline && matches!(stmt, ast::Stmt::Assign(_)))
                        });
                    }
                    source_nodes.push((definition, record));
                }
            }
        }
        let definitions = inheritance::resolve(graph, &source_nodes, &ids, &resolved)?;
        let mut data_names: HashSet<_> = definitions
            .iter()
            .flat_map(|class| {
                class.static_bindings.iter().filter_map(|(name, value)| {
                    matches!(value, ClassValue::Runtime { .. }).then_some(name.as_str())
                })
            })
            .collect();
        data_names.insert("__doc__");
        let (attribute_writes, written_class_docs) =
            constants::attribute_writes(graph, &data_names);
        Ok(Self {
            definitions,
            attribute_writes,
            written_class_docs,
            ids,
            tuples,
            exceptions: resolved.ids,
            exception_declarations: resolved.named,
        })
    }
}

/// A literal inline namedtuple factory supplies immutable tuple fields.
/// Exclude hooks, default evaluation, descriptor shadowing and other class
/// body execution before relying on either reachability or a sealed layout.
pub(crate) fn inline_namedtuple(
    graph: &SourceGraph,
    module: usize,
    class: &ast::StmtClassDef,
) -> Option<Vec<String>> {
    let args = class.arguments.as_ref()?;
    let [ast::Expr::Call(call)] = args.args.as_ref() else {
        return None;
    };
    let [
        ast::Expr::StringLiteral(name),
        ast::Expr::StringLiteral(fields),
    ] = call.arguments.args.as_ref()
    else {
        return None;
    };
    if !args.keywords.is_empty()
        || !class.decorator_list.is_empty()
        || class.type_params.is_some()
        || !call.arguments.keywords.is_empty()
        || name.value.to_str() != class.name.as_str()
        || graph.resolve(module, &call.func) != Some(Binding::Intrinsic(Intrinsic::NamedTuple))
    {
        return None;
    }
    let fields: Vec<_> = fields
        .value
        .to_str()
        .split(|c: char| c == ',' || c.is_whitespace())
        .filter(|n| !n.is_empty())
        .collect();
    let mut names = HashSet::new();
    if fields.is_empty()
        || fields.iter().any(|&n| {
            !n.is_ascii()
                || n.starts_with('_')
                || !ruff_python_stdlib::identifiers::is_identifier(n)
                || !names.insert(n)
        })
    {
        return None;
    }
    for item in &class.body {
        match item {
            ast::Stmt::Assign(a)
                if matches!(a.targets.as_slice(), [ast::Expr::Name(n)]
                    if empty_slots(n.id.as_str(), &a.value) && names.insert("__slots__")) => {}
            ast::Stmt::Pass(_) => {}
            ast::Stmt::Expr(e) if e.value.is_string_literal_expr() => {}
            ast::Stmt::FunctionDef(f)
                if !f.is_async
                    && f.type_params.is_none()
                    && (!f.name.starts_with('_')
                        || matches!(f.name.as_str(), "__repr__" | "__str__"))
                    && imre_ast::parameter_defaults(&f.parameters).next().is_none()
                    && (f.decorator_list.is_empty()
                        || (!f.name.starts_with('_')
                            && !names.contains("property")
                            && matches!(f.decorator_list.as_slice(), [d]
                                if graph.reads_builtin(module, &d.expression, "property"))))
                    && names.insert(f.name.as_str()) => {}
            _ => return None,
        }
    }
    Some(fields.into_iter().map(str::to_owned).collect())
}

/// Only the sealed contextlib origin can supply the inherited entry protocol.
/// Parameterization is erased by Python for inheritance. Reject dynamic slices.
pub(crate) fn context_base(graph: &SourceGraph, module: usize, base: &ast::Expr) -> bool {
    let origin = base.as_subscript_expr().map_or(base, |s| s.value.as_ref());
    if graph.resolve(module, origin)
        != Some(Binding::Intrinsic(Intrinsic::Named(
            "contextlib.AbstractContextManager",
        )))
    {
        return false;
    }
    let Some(sub) = base.as_subscript_expr() else {
        return true;
    };
    let arg = sub.slice.as_ref();
    match graph.resolve(module, arg) {
        Some(Binding::Definition(id)) => matches!(
            graph.modules[id.module].parsed.syntax().body[id.statement],
            ast::Stmt::ClassDef(_)
        ),
        None => arg.as_name_expr().is_some_and(|n| {
            matches!(
                n.id.as_str(),
                "object" | "int" | "bool" | "str" | "float" | "bytes"
            ) && !graph.modules[module].bindings.contains_key(n.id.as_str())
        }),
        _ => false,
    }
}

/// Resolve the origin of a Mapping base, including aliases and its two static type arguments.
pub(crate) fn mapping_base(graph: &SourceGraph, module: usize, expression: &ast::Expr) -> bool {
    let origin = match expression {
        ast::Expr::Subscript(subscript) => {
            let ast::Expr::Tuple(args) = &*subscript.slice else {
                return false;
            };
            if args.elts.len() != 2 || !args.elts.iter().all(|arg| match graph.resolve(module, arg) {
                Some(Binding::Definition(id)) => matches!(graph.modules[id.module].parsed.syntax().body[id.statement], ast::Stmt::ClassDef(_)),
                None => matches!(arg, ast::Expr::Name(n) if matches!(n.id.as_str(), "int" | "bool" | "float" | "str" | "bytes" | "list" | "tuple" | "dict" | "set" | "object")),
                _ => false,
            })
            {
                return false;
            }
            subscript.value.as_ref()
        }
        origin => origin,
    };
    matches!(
        graph.resolve(module, origin),
        Some(Binding::Intrinsic(
            Intrinsic::Mapping | Intrinsic::TYPING_MAPPING
        ))
    )
}

fn unittest_skip_decorator(
    graph: &SourceGraph,
    module: usize,
    decorator: &ast::Decorator,
    class_names: Option<&HashSet<String>>,
) -> Result<Option<SkipDecorator>, String> {
    let ast::Expr::Call(call) = &decorator.expression else {
        return Ok(None);
    };
    let ast::Expr::Attribute(attr) = call.func.as_ref() else {
        return Ok(None);
    };
    if class_names.is_some_and(|names| {
        attr.value
            .as_name_expr()
            .is_none_or(|owner| names.contains(owner.id.as_str()))
    }) {
        return Ok(None);
    }
    let Some(Binding::Module(owner)) = graph.resolve(module, &attr.value) else {
        return Ok(None);
    };
    if !graph.modules[owner].is_bundled("unittest") {
        return Ok(None);
    }
    let unless = match attr.attr.as_str() {
        "skipIf" => false,
        "skipUnless" => true,
        _ => return Ok(None),
    };
    let ([condition, reason], []) = (
        call.arguments.args.as_ref(),
        call.arguments.keywords.as_ref(),
    ) else {
        return Err(graph.modules[module].error(
            call,
            "native unittest skip decorators require condition and reason as positional arguments",
        ));
    };
    Ok(Some(SkipDecorator {
        unless,
        condition: condition.clone(),
        reason: reason.clone(),
    }))
}

fn ordering_decorator(graph: &SourceGraph, module: usize, node: &ast::StmtClassDef) -> bool {
    graph.modules[module].is_python_source()
        && matches!(node.decorator_list.as_slice(), [decorator]
        if graph.resolve(module, &decorator.expression)
            == Some(Binding::Intrinsic(Intrinsic::TotalOrdering)))
}

fn identity_skip_decorator(graph: &SourceGraph, module: usize, decorator: &ast::Decorator) -> bool {
    let ast::Expr::Call(call) = &decorator.expression else {
        return false;
    };
    let ast::Expr::Attribute(attr) = &*call.func else {
        return false;
    };
    let Ok(Some(skip)) = unittest_skip_decorator(graph, module, decorator, None) else {
        return false;
    };
    if !matches!(skip.reason, ast::Expr::StringLiteral(_))
        || !graph
            .session
            .is_stdlib_module(module, &attr.value, "unittest")
    {
        return false;
    }
    let truth = match &skip.condition {
        ast::Expr::BooleanLiteral(literal) => literal.value,
        ast::Expr::Attribute(attr) if graph.session.is_stdlib_module(module, &attr.value, "os") => {
            let Some(Binding::Intrinsic(Intrinsic::BoolConstant(value))) =
                graph.resolve(module, &skip.condition)
            else {
                return false;
            };
            value
        }
        ast::Expr::Call(probe)
            if graph.reads_builtin(module, &probe.func, "hasattr")
                && probe.arguments.keywords.is_empty()
                && let [object @ ast::Expr::Name(_), ast::Expr::StringLiteral(name)] =
                    probe.arguments.args.as_ref()
                && graph.session.is_stdlib_module(module, object, "os")
                && graph.resolve(module, object)
                    == Some(Binding::IntrinsicModule(IntrinsicModule::Os))
                && matches!(
                    IntrinsicModule::Os.symbol(name.value.to_str()),
                    Some(Binding::Intrinsic(Intrinsic::Credential(_)))
                ) =>
        {
            true
        }
        _ => return false,
    };
    truth == skip.unless
}

/// State hooks are ordinary synchronous instance methods when explicitly
/// called. This admits no reducer dispatch. In particular copy.copy checks
/// the source MRO for custom reconstruction before taking the raw-copy path.
fn direct_state_method(method: &ast::StmtFunctionDef) -> bool {
    let arity = match method.name.as_str() {
        "__getstate__" => 1,
        "__setstate__" => 2,
        _ => return false,
    };
    !method.is_async
        && method.type_params.is_none()
        && method.decorator_list.is_empty()
        && method.parameters.len() == arity
        && method.parameters.args.len() + method.parameters.posonlyargs.len() == arity
        && method
            .parameters
            .iter_non_variadic_params()
            .all(|p| p.default.is_none())
        && !imre_ast::code_flags::is_generator(&method.body)
}

/// copy.replace calls the ordinary class method with one positional
/// receiver and keyword changes. Never infer a field copy from the name.
fn direct_replacement(method: &ast::StmtFunctionDef) -> bool {
    method.name.as_str() == "__replace__"
        && !method.is_async
        && method.type_params.is_none()
        && method.decorator_list.is_empty()
        && !(method.parameters.posonlyargs.is_empty() && method.parameters.args.is_empty())
        && !imre_ast::code_flags::is_generator(&method.body)
}

/// These slots have a checked receiver at each explicit call or
/// bound-method access. The copy protocol uses the same dispatch path.
/// Reducer detection continues to inspect the original class dictionary.
pub(crate) fn direct_record_protocol(method: &ast::StmtFunctionDef) -> bool {
    direct_state_method(method) || direct_replacement(method)
}

pub(crate) fn defines_pickle_reducer(node: &ast::StmtClassDef, direct_state: bool) -> bool {
    let reducer = |name: &str| matches!(name, "__reduce__" | "__reduce_ex__" | "__getstate__");
    let binding = |target: &ast::Expr| {
        target
            .as_name_expr()
            .is_some_and(|n| reducer(n.id.as_str()))
    };
    node.body.iter().any(|stmt| match stmt {
        ast::Stmt::FunctionDef(f) => {
            reducer(f.name.as_str()) && !(direct_state && direct_state_method(f))
        }
        ast::Stmt::Assign(a) => a.targets.iter().any(binding),
        ast::Stmt::AnnAssign(a) => a.value.is_some() && binding(&a.target),
        _ => false,
    })
}

fn collect_class<'syntax>(
    graph: &SourceGraph,
    module: &SourceModule,
    definition: DefinitionId,
    source: &Cow<'syntax, ast::StmtClassDef>,
    parents: [Option<(usize, &Class)>; 2],
    declarations: &exceptions::Declarations,
) -> Result<Class<'syntax>, Report> {
    let node = source.as_ref();
    let exception_layout = declarations.layouts.contains(&definition);
    let positional_payload = declarations.positional_payloads.contains(&definition);
    let exceptions = &declarations.ids;
    let base = parents[0];
    let stream_base = node.arguments.as_ref().and_then(|args| {
        args.args.first().filter(|arg| {
            graph.resolve(definition.module, arg)
                == Some(Binding::Intrinsic(Intrinsic::Named("io.TextIOWrapper")))
        })
    });
    let ordering_layout = module.is_python_source()
        && !exception_layout
        && stream_base.is_none()
        && parents[1].is_none()
        && base
            .is_none_or(|(_, parent)| parent.dataclass.is_none() && parent.enum_members.is_none());
    let total_ordering = ordering_layout && ordering_decorator(graph, definition.module, node);
    let inherited_slots = parents
        .iter()
        .flatten()
        .any(|(_, parent)| parent.fixed_slots);
    let dataclass_extension = inherited_slots
        && base
            .is_some_and(|(_, parent)| parent.dataclass.is_some() && parent.generated_initializer)
        && !node.decorator_list.is_empty()
        && matches!(dataclasses::options(graph, definition.module, node), Ok(Some(d)) if d.init && !d.slots && !d.value_struct);
    if inherited_slots
        && (parents[1].is_some()
            || exception_layout
            || (!node.decorator_list.is_empty() && !dataclass_extension && !total_ordering)
            || node.type_params.is_some()
            || !node.arguments.as_ref().is_some_and(|args| {
                args.keywords.is_empty()
                    && matches!(
                        args.args.as_ref(),
                        [ast::Expr::Name(_) | ast::Expr::Attribute(_)]
                    )
            }))
    {
        return Err(module.diagnostic(
            node,
            "subclasses of a fixed slotted class require Python class construction",
        ));
    }
    let http = enums::HttpEnum::bundled(module, node);
    let is_enum = http.is_some() || node.arguments.as_ref().is_some_and(|arguments| {
        matches!(arguments.args.as_ref(), [base] if matches!(graph.resolve(definition.module, base), Some(Binding::Intrinsic(Intrinsic::StrEnum | Intrinsic::StandardEnum | Intrinsic::IntEnum))))
            && arguments.keywords.is_empty()
    });
    let direct_mapping = node.arguments.as_ref().is_some_and(|args| {
        args.args
            .iter()
            .any(|arg| mapping_base(graph, definition.module, arg))
    });
    let mapping = direct_mapping || base.is_some_and(|(_, parent)| parent.mapping);
    let keywords = node
        .arguments
        .as_ref()
        .map_or(&[][..], |args| args.keywords.as_ref());
    let abc_meta = match keywords {
        [] => false,
        _ if graph.abc_metaclass(definition.module, keywords) => true,
        _ => {
            return Err(module.diagnostic(
                node,
                "class metaclasses and keyword arguments are unsupported",
            ));
        }
    };
    let direct_context = node.arguments.as_ref().is_some_and(|args| {
        args.args
            .iter()
            .any(|arg| context_base(graph, definition.module, arg))
    });
    let context_manager = direct_context || base.is_some_and(|(_, parent)| parent.context_manager);
    let abc = abc_meta
        || context_manager
        || mapping
        || base.is_some_and(|(_, parent)| parent.abc)
        || node.arguments.as_ref().is_some_and(|args| {
            args.args.iter().any(|arg| {
                graph.resolve(definition.module, arg) == Some(Binding::Intrinsic(Intrinsic::Abc))
            })
        });
    if node.type_params.is_some() {
        return Err(module.diagnostic(
            node,
            "generic classes are unsupported. Use a concrete field type",
        ));
    }
    let mut enum_members = is_enum.then(enums::Members::default);
    if let Some(members) = &mut enum_members {
        members.http = http;
        members.int_enum = http.is_none() && node.arguments.as_ref().is_some_and(|args| {
            matches!(args.args.as_ref(), [base]
                if graph.resolve(definition.module, base) == Some(Binding::Intrinsic(Intrinsic::IntEnum)))
        });
        if members.int_enum
            && (!node.decorator_list.is_empty()
                || !node.body.iter().all(|stmt| {
                    matches!(stmt, ast::Stmt::Assign(_))
                        || matches!(stmt, ast::Stmt::Expr(e) if e.value.is_string_literal_expr())
                        || matches!(stmt, ast::Stmt::FunctionDef(f) if !f.is_async
                            && f.decorator_list.is_empty() && f.type_params.is_none()
                            && f.name.as_str() != "mro")
                }))
        {
            return Err(module.diagnostic(
                node,
                "IntEnum requires members and ordinary instance methods",
            ));
        }
        members.plain = node.arguments.as_ref().is_some_and(|args| {
            graph.resolve(definition.module, &args.args[0])
                == Some(Binding::Intrinsic(Intrinsic::StandardEnum))
        });
    }
    let direct_state =
        node.decorator_list.is_empty() && enum_members.is_none() && !exception_layout;
    if defines_pickle_reducer(node, direct_state)
        && !enum_members.as_ref().is_some_and(|members| members.plain)
    {
        return Err(module.diagnostic(node, "pickle reducers are unsupported on native classes"));
    }
    let mut skip_decorators = Vec::new();
    for decorator in &node.decorator_list {
        let Some(skip) = unittest_skip_decorator(graph, definition.module, decorator, None)? else {
            skip_decorators.clear();
            break;
        };
        skip_decorators.push(skip);
    }
    let dataclass = if total_ordering
        || http.is_some()
        || !skip_decorators.is_empty()
        || node.decorator_list.is_empty()
    {
        None
    } else if let Some(options) = dataclasses::options(graph, definition.module, node)? {
        Some(options)
    } else {
        return Err(module.diagnostic(
            &node.decorator_list[0],
            "unsupported class decorator. Use an undecorated class or a supported dataclass",
        ));
    };
    if parents.iter().flatten().any(|(_, parent)| {
        parent.dataclass.is_some() && parent.concrete_methods.contains("__hash__")
    }) {
        return Err(module.diagnostic(node, "inheriting an explicit dataclass hash is unsupported"));
    }
    let value_struct = dataclass.is_some_and(|options| options.value_struct);
    if base.is_some_and(|(_, parent)| parent.dataclass.is_some_and(|options| options.value_struct))
        || value_struct && node.arguments.as_ref().is_some_and(|args| !args.is_empty())
    {
        return Err(module.diagnostic(node, "an imre.struct is final and cannot inherit fields"));
    }
    if value_struct {
        for statement in &node.body {
            match statement {
                ast::Stmt::AnnAssign(field) if field.value.is_none() => {}
                ast::Stmt::FunctionDef(method)
                    if !method.name.starts_with("__") && method.decorator_list.is_empty() => {}
                ast::Stmt::Pass(_) => {}
                ast::Stmt::Expr(stmt) if matches!(&*stmt.value, ast::Expr::StringLiteral(_)) => {}
                _ => {
                    return Err(module.diagnostic(
                        statement,
                        "imre.struct supports required fields and ordinary instance methods",
                    ));
                }
            }
        }
    }
    let forwarder = exception_layout
        .then(|| ForwardingInitializer::collect(graph, definition, node, base.map(|(_, c)| c)))
        .flatten();
    if base.is_some_and(|(_, c)| c.forwarder.is_some()) && forwarder.is_none() {
        return Err(module.diagnostic(
            node,
            "a subclass of a variadic exception must forward a fixed set of constructor parameters",
        ));
    }
    let mut names = HashSet::new();
    let mut class_bindings = HashSet::new();
    let mut deprecated_forwards = HashMap::new();
    // Local descriptor declarations. Inheriting an abstract name does
    // not enter a getter in the subclass's execution namespace.
    let mut abstract_properties = HashMap::<String, bool>::new();
    let mut delegate_name = None;
    let mut concrete_methods: HashSet<_> = parents
        .iter()
        .flatten()
        .flat_map(|(_, parent)| parent.concrete_methods.iter().cloned())
        .collect();
    let mut abstract_methods = base
        .map(|(_, parent)| parent.abstract_methods.clone())
        .unwrap_or_default();
    if direct_context {
        abstract_methods.insert("__exit__".to_owned());
    }
    if direct_mapping {
        for primitive in ["__getitem__", "__iter__", "__len__"] {
            if !base.is_some_and(|(_, parent)| {
                parent.methods.iter().any(|m| m.name.as_str() == primitive)
            }) {
                abstract_methods.insert(primitive.to_owned());
            }
        }
    }
    let mut exception_aliases =
        base.map_or_else(HashMap::new, |(_, b)| b.exception_aliases.clone());
    let mut static_bindings = base.map_or_else(HashMap::new, |(_, b)| b.static_bindings.clone());
    if let Some((_, sibling)) = parents[1] {
        // A fieldless sibling can contribute class data. Retain the
        // original owner so initialization runs exactly once.
        for (name, binding) in &sibling.static_bindings {
            static_bindings
                .entry(name.clone())
                .or_insert_with(|| binding.clone());
        }
    }
    // Python establishes a class's own __doc__ even when there is
    // no leading literal. A base's documentation never supplies it.
    static_bindings.remove("__doc__");
    let mut hash = None;
    let mut custom_eq = None;
    let mut fields = base
        .map(|(_, base)| base.fields.clone())
        .unwrap_or_default();
    if dataclass.is_some()
        && fields
            .iter()
            .any(|field| matches!(field.ty, FieldType::InitialStore(_)))
    {
        return Err(module.diagnostic(node, "dataclass fields require an explicit annotation"));
    }
    if let Some((_, base)) = base
        && (base.enum_members.is_some()
            || base
                .dataclass
                .is_some_and(|b| dataclass.is_none_or(|d| d.frozen != b.frozen)))
    {
        return Err(module.diagnostic(node, "incompatible base for a fixed-layout class"));
    }
    let mut methods: Vec<ClassMethod> = Vec::new();
    let mut method_kinds = Vec::new();
    let mut initializer = None;
    let mut allocation_guard = None;
    let slot_root = !is_enum
        && dataclass.is_none_or(|d| d.init && !d.slots && !d.value_struct)
        && !exception_layout
        && !abc
        && !mapping
        && parents.iter().all(Option::is_none)
        && node.arguments.as_ref().is_none_or(|args| {
            args.keywords.is_empty()
                && (args.args.is_empty()
                    || matches!(args.args.as_ref(), [base]
                    if graph.reads_builtin(definition.module, base, "object")))
        });
    // An empty slotted interface contributes no storage. Permit the
    // first concrete tuple of descriptors only across a single checked
    // base. An unslotted intermediate class reintroduces a dictionary.
    let extends_empty_slots = base.is_some_and(|(_, parent)| {
        parent.slots_only
            && parent.fields.is_empty()
            && parent.dataclass.is_none()
            && !parent.mapping
            && !parent.context_manager
    }) && parents[1].is_none()
        && !is_enum
        && !exception_layout
        && node.decorator_list.is_empty()
        && node.arguments.as_ref().is_some_and(|args| {
            args.keywords.is_empty()
                && matches!(
                    args.args.as_ref(),
                    [ast::Expr::Name(_) | ast::Expr::Attribute(_)]
                )
        });
    let capture_method = |method: &ast::StmtFunctionDef| match source {
        Cow::Borrowed(_) => MethodSource::Parsed(
            module.parsed.clone(),
            AstNodeRef::new(&module.parsed, method),
        ),
        Cow::Owned(_) => MethodSource::Owned(Arc::new(method.clone())),
    };
    let marked_abstract = |method: &ast::StmtFunctionDef| {
        let decorators = match method.decorator_list.as_slice() {
            [property, rest @ ..]
                if abc
                    && graph.reads_builtin(definition.module, &property.expression, "property")
                    && method.parameters.len() == 1
                    && !method.is_async =>
            {
                rest
            }
            other => other,
        };
        matches!(decorators, [decorator]
            if graph.resolve(definition.module, &decorator.expression) == Some(Binding::Intrinsic(Intrinsic::AbstractMethod)))
    };
    // A bare annotation in a constructor-free ABC describes a value its
    // subclasses may provide. Preserve this through fieldless intermediate
    // interfaces, but never discard a storage parent's field contract.
    let abc_interface = abc
        && !mapping
        && !context_manager
        && dataclass.is_none()
        && !exception_layout
        && parents[1].is_none()
        && node.arguments.as_ref().is_some_and(|args| {
            args.keywords.is_empty()
                && matches!(args.args.as_ref(), [parent] if match base {
                    None => graph.resolve(definition.module, parent)
                        == Some(Binding::Intrinsic(Intrinsic::Abc)),
                    Some((_, class)) => class.abc
                        && class.dataclass.is_none()
                        && class.fields.is_empty(),
                })
        });
    let annotations_only = (abc_interface
        || (slot_root
            && node
                .body
                .iter()
                .any(|stmt| matches!(stmt, ast::Stmt::FunctionDef(f) if marked_abstract(f)))))
        && !node.body.iter().any(|stmt| {
            matches!(graph.runtime_class_item(definition.module, stmt),
                ast::Stmt::FunctionDef(f) if f.name.as_str() == "__init__")
        });
    // Python disables an inherited hash when this class defines
    // equality without spelling out a hash. A pruned equality body
    // still contributes its descriptor to the class namespace.
    let inherited_hash = !module.bundled
        && !is_enum
        && !exception_layout
        && dataclass.is_none()
        && parents[1].is_none()
        && base.is_some_and(|(_, parent)| {
            parent.dataclass.is_none() && parent.concrete_methods.contains("__hash__")
        });
    // A single plain storage parent can supply object defaults or a
    // complete pair of concrete methods. Descriptors, abstract methods
    // and a deliberately disabled hash require different rules.
    let plain_key_parent = !module.bundled
        && !is_enum
        && dataclass.is_none()
        && !exception_layout
        && !abc
        && !mapping
        && stream_base.is_none()
        && parents[1].is_none()
        && node
            .arguments
            .as_ref()
            .is_some_and(|args| args.keywords.is_empty() && args.args.len() == 1)
        && base.is_some_and(|(_, parent)| {
            graph.modules[parent.definition.module].is_python_source()
                && parent.dataclass.is_none()
                && parent.enum_members.is_none()
                && !parent.mapping
                && !parent.abc
                && parent.custom_eq.is_none()
                && ["__eq__", "__hash__"].iter().all(|&name| {
                    !parent.abstract_methods.contains(name)
                        && !parent.static_bindings.contains_key(name)
                })
        });
    let fresh_key_slots = plain_key_parent
        && base.is_some_and(|(_, parent)| {
            ["__eq__", "__hash__"]
                .iter()
                .all(|&name| !parent.concrete_methods.contains(name))
        });
    // A replacement must spell out both methods. Check the source
    // declarations too, since reachability may omit an unused body.
    // This permission never supplies an inherited hash to a class that
    // only defines equality.
    let replaces_key_pair = plain_key_parent
        && base.is_some_and(|(_, parent)| {
            ["__eq__", "__hash__"].iter().all(|&name| {
                parent.concrete_methods.contains(name)
                    && parent.node.body.iter().any(|item| {
                        matches!(item,
                    ast::Stmt::FunctionDef(f) if f.name.as_str() == name
                        && f.decorator_list.is_empty() && !f.is_async)
                    })
            })
        });
    // A fully abstract interface also has no concrete slot to displace.
    let implements_key_pair = parents[1].is_none()
        && base.is_some_and(|(_, parent)| {
            parent.abc
                && parent.dataclass.is_none()
                && ["__hash__", "__eq__"].into_iter().all(|slot| {
                    parent.abstract_methods.contains(slot)
                        && !parent.concrete_methods.contains(slot)
                        && !parent.static_bindings.contains_key(slot)
                })
        })
        && node
            .arguments
            .as_ref()
            .is_some_and(|args| args.keywords.is_empty() && args.args.len() == 1);
    let mut defines_equality = false;
    let mut defines_hash = false;
    let mut fixed_slots = None;
    let mut empty_declaration = false;
    for (ordinal, statement) in node.body.iter().enumerate() {
        let statement = graph.runtime_class_item(definition.module, statement);
        // A call through an upcast uses its declared layout. Do not erase an
        // override which could select a different callable at runtime.
        // Bind private methods in their defining class. The stored name,
        // unlike the function's original name, participates in overrides.
        let private = statement
            .as_function_def_stmt()
            .and_then(|method| private_field(node.name.as_str(), method.name.as_str()));
        let member = match statement {
            ast::Stmt::FunctionDef(f) => Some(private.as_deref().unwrap_or(f.name.as_str())),
            ast::Stmt::ClassDef(c) => Some(c.name.as_str()),
            ast::Stmt::AnnAssign(a) => a.target.as_name_expr().map(|n| n.id.as_str()),
            ast::Stmt::Assign(a) => a
                .targets
                .first()
                .and_then(ast::Expr::as_name_expr)
                .map(|n| n.id.as_str()),
            _ => None,
        };
        if (slot_root || fresh_key_slots || inherited_hash)
            && dataclass.is_none()
            && member == Some("__hash__")
            && constants::disabled_hash(graph, definition.module, statement)
        {
            if !names.insert("__hash__".to_owned()) {
                return Err(module.diagnostic(statement, "duplicate __hash__ binding"));
            }
            class_bindings.insert("__hash__".into());
            concrete_methods.remove("__hash__");
            static_bindings.insert("__hash__".into(), ClassValue::DisabledHash);
            continue;
        }
        if member.is_some_and(|name| deprecated_forwards.contains_key(name)) {
            return Err(
                module.diagnostic(statement, "cannot replace a deprecated forwarding method")
            );
        }
        let exception_integer = if exception_layout && member.is_some() {
            constants::exception_integer(graph, definition, ordinal)
        } else {
            None
        };
        if let Some(name) = member
            && let Some(binding) = parents
                .iter()
                .flatten()
                .find_map(|(_, p)| p.static_bindings.get(name))
        {
            match (binding, statement) {
                (_, ast::Stmt::Assign(a))
                    if empty_slots(name, &a.value)
                        || (name == "__match_args__" && a.value.is_tuple_expr())
                        || ((inherited_slots || extends_empty_slots)
                            && name == "__slots__"
                            && (a.value.is_tuple_expr()
                                || (dataclass_extension && a.value.is_list_expr()))) => {}
                (_, ast::Stmt::FunctionDef(_)) if context_method(name) => {
                    static_bindings.remove(name);
                }
                (ClassValue::ExceptionInteger(_), ast::Stmt::Assign(_))
                    if exception_integer.is_some() => {}
                (ClassValue::Runtime { .. }, ast::Stmt::Assign(_)) => {}
                (ClassValue::String(_), ast::Stmt::Assign(assign))
                    if matches!(&*assign.value, ast::Expr::StringLiteral(_)) => {}
                (
                    ClassValue::String(_) | ClassValue::Runtime { .. },
                    ast::Stmt::FunctionDef(method),
                ) if (marked_abstract(method)
                    && method.decorator_list.len() == 2
                    && !class_bindings.contains("property"))
                    || method_kind(graph, definition.module, method, &class_bindings)?
                        == MethodKind::Property =>
                {
                    static_bindings.remove(name);
                }
                _ => {
                    return Err(module
                        .diagnostic(statement, "overriding a fixed class binding is unsupported"));
                }
            }
        }
        match statement {
            ast::Stmt::Assign(member) if let Some(members) = &mut enum_members => {
                let name =
                    members.declare(graph, module, definition.module, member, &class_bindings)?;
                names.insert(name.clone());
                class_bindings.insert(name);
            }
            ast::Stmt::AnnAssign(field)
                if let (Some(name), Some(value)) =
                    (field.target.as_name_expr(), field.value.as_deref())
                    && exceptions::constructor_annotation(
                        graph,
                        definition.module,
                        &field.annotation,
                    )
                    && let Some(target) =
                        exceptions::alias(graph, definition.module, value, exceptions) =>
            {
                if !names.insert(name.id.to_string()) {
                    return Err(module.diagnostic(name, "duplicate class binding"));
                }
                abstract_methods.remove(name.id.as_str());
                class_bindings.insert(name.id.to_string());
                exception_aliases.insert(name.id.to_string(), target);
            }
            ast::Stmt::AnnAssign(field)
                if !is_enum
                    && dataclass.is_none()
                    && !exception_layout
                    && node.decorator_list.is_empty()
                    && field.simple
                    && let Some(name) = field.target.as_name_expr()
                    && let Some(binding) = constants::fixed_constructor(
                        graph,
                        definition.module,
                        field,
                        &class_bindings,
                    )
                    .filter(|id| !exceptions.contains_key(id))
                    .map(|id| ClassValue::Binding(Binding::Definition(id)))
                    .or_else(|| {
                        (constants::empty_constructor(
                            graph,
                            definition.module,
                            field,
                            &class_bindings,
                        ) || constants::final_data(
                            graph,
                            definition.module,
                            field,
                            &class_bindings,
                        ))
                        .then_some(ClassValue::Runtime {
                            owner: definition,
                            ordinal,
                        })
                    }) =>
            {
                let member = name.id.as_str();
                // type.__name__ is a data descriptor on the metaclass. A
                // literal under this key is visible on instances only.
                let binding = if member == "__name__"
                    && let Some(ast::Expr::StringLiteral(text)) = field.value.as_deref()
                {
                    crate::frontend::check_string(text, &module.source)?;
                    ClassValue::String(text.value.to_str().to_owned())
                } else {
                    binding
                };
                if !names.insert(member.to_owned())
                    || (member.starts_with("__")
                        && !(member == "__name__" && matches!(binding, ClassValue::String(_))))
                    || base.is_some_and(|(_, b)| {
                        b.fields.iter().any(|f| f.name == member)
                            || b.concrete_methods.contains(member)
                            || b.exception_aliases.contains_key(member)
                    })
                {
                    return Err(
                        module.diagnostic(name, "duplicate or reserved static class binding")
                    );
                }
                abstract_methods.remove(member);
                class_bindings.insert(member.to_owned());
                static_bindings.insert(member.to_owned(), binding);
            }
            ast::Stmt::AnnAssign(field)
                if !is_enum
                    && (field.value.is_none()
                        || dataclass.is_some()
                        || (exception_layout
                            && base.is_none()
                            && forwarder.is_none()
                            && !positional_payload
                            && exceptions::optional_default(field))) =>
            {
                if dataclass.is_some() && !field.simple {
                    return Err(module.diagnostic(
                        field,
                        "dataclass fields require an unparenthesized name annotation",
                    ));
                }
                let ast::Expr::Name(name) = &*field.target else {
                    return Err(
                        module.diagnostic(field, "a field declaration must annotate one name")
                    );
                };
                let name = name.id.as_str();
                if dataclass.is_some() && inherited_dataclass_default(name, field) {
                    return Err(module.diagnostic(
                        field,
                        "dataclass field 'mro' inherits a default from type.mro. Use dataclasses.field() for a required field",
                    ));
                }
                if annotations_only
                    && field.value.is_none()
                    && (!abc_interface || (field.simple && !name.starts_with("__")))
                {
                    continue;
                }
                if name.starts_with("__") {
                    return Err(
                        module.diagnostic(field, "field names starting with '__' are reserved")
                    );
                }
                if names.contains(name) {
                    return Err(
                        module.diagnostic(field, &format!("duplicate class member {name:?}"))
                    );
                }
                if concrete_methods.contains(name) {
                    return Err(module.diagnostic(
                        field,
                        &format!("a fixed field cannot replace method {name:?}"),
                    ));
                }
                if dataclass.is_some() && field.value.is_none() && abstract_methods.contains(name) {
                    return Err(module.diagnostic(
                        field,
                        "a dataclass field inherits a default from an abstract method. Use dataclasses.field() for a required field",
                    ));
                }
                let declared_field = dataclasses::field(
                    graph,
                    definition.module,
                    field,
                    name,
                    dataclass.as_ref(),
                    &class_bindings,
                )?;
                // A scalar default remains on the class. A default factory initializes
                // only the instance, so it cannot implement an inherited abstract method.
                if matches!(declared_field.default, Some(FieldDefault::Scalar(_))) {
                    abstract_methods.remove(name);
                } else if dataclass.is_some_and(|options| options.slots)
                    && abstract_methods.contains(name)
                {
                    return Err(module.diagnostic(
                        field,
                        "a slot replacing an abstract method requires native class construction",
                    ));
                }
                if let Some(index) = fields.iter().position(|inherited| inherited.name == name) {
                    if dataclass.is_none() {
                        if parents[1].is_some()
                            || !base.is_some_and(|(_, parent)| parent.dataclass.is_none())
                            || !inheritance::same_annotation(
                                graph,
                                definition.module,
                                &fields[index],
                                field,
                            )
                        {
                            return Err(
                                module.diagnostic(field, "an inherited field cannot be redeclared")
                            );
                        }
                    } else if dataclass_extension {
                        return Err(module.diagnostic(
                            field,
                            "a dataclass cannot replace an inherited fixed slot",
                        ));
                    } else {
                        fields[index] = declared_field;
                    }
                } else {
                    fields.push(declared_field);
                }
                names.insert(name.to_owned());
                if field.value.is_some() {
                    class_bindings.insert(name.to_owned());
                }
            }
            ast::Stmt::FunctionDef(method)
                if let Some(members) = &mut enum_members
                    && (members.plain
                        || members.int_enum && method.name.as_str() == "__repr__")
                    && enums::member_protocol(
                        graph,
                        definition.module,
                        node.name.as_str(),
                        method,
                    ) =>
            {
                let name = method.name.to_string();
                if !names.insert(name.clone()) {
                    return Err(module.diagnostic(method, "duplicate Enum protocol"));
                }
                members.qualified_repr |= name == "__repr__";
                class_bindings.insert(name);
            }
            // The immutable CPython constructors initialize the member table, including
            // HTTPMethod's custom repr. Category properties keep their original bodies.
            ast::Stmt::FunctionDef(method)
                if http.is_some() && method.name.as_str() == "__new__"
                    || http == Some(enums::HttpEnum::Method)
                        && method.name.as_str() == "__repr__" => {}
            ast::Stmt::FunctionDef(method) => {
                let abstract_method = marked_abstract(method)
                    && (method.decorator_list.len() == 1 || !class_bindings.contains("property"));
                let name = private.as_deref().unwrap_or(method.name.as_str());
                // property.setter builds a new descriptor with the old
                // getter. Even a concrete setter leaves an abstract getter
                // abstract. Check this before reachability can drop a body
                // or a same-name method can clear the inherited obligation.
                let setter = method
                    .decorator_list
                    .split_first()
                    .and_then(|(first, rest)| {
                        let a = first.expression.as_attribute_expr()?;
                        (a.attr.as_str() == "setter")
                            .then_some((a.value.as_name_expr()?.id.as_str(), rest))
                    });
                if let Some((owner, rest)) = setter
                    && let Some(filled) = abstract_properties.get_mut(owner)
                {
                    let abstract_setter = matches!(rest, [decorator] if
                        graph.resolve(definition.module, &decorator.expression)
                            == Some(Binding::Intrinsic(Intrinsic::AbstractMethod)));
                    if name != owner
                        || *filled
                        || (!rest.is_empty() && !abstract_setter)
                        || method.is_async
                        || method.type_params.is_some()
                        || method.parameters.len() != 2
                        || method.parameters.posonlyargs.len() + method.parameters.args.len() != 2
                        || method
                            .parameters
                            .iter_non_variadic_params()
                            .any(|p| p.default.is_some())
                        || !abstract_declaration(method)
                    {
                        return Err(module.diagnostic(method,
                            "a setter on an abstract getter must be one same-name declaration with self and a value"));
                    }
                    *filled = true;
                    continue;
                }
                if abstract_properties.contains_key(name) {
                    return Err(module.diagnostic(
                        method,
                        "a local abstract property may only be extended by its setter",
                    ));
                }
                if abc
                    && let Some((_, [decorator])) = setter
                    && graph.resolve(definition.module, &decorator.expression)
                        == Some(Binding::Intrinsic(Intrinsic::AbstractMethod))
                {
                    return Err(module.diagnostic(
                        method,
                        "an abstract setter requires a local abstract getter",
                    ));
                }
                let detach_finalizer = stream_base.is_some() && name == "__del__";
                if detach_finalizer
                    && !text_streams::detach_finalizer(graph, definition.module, method)
                {
                    return Err(module.diagnostic(
                        method,
                        "a text stream finalizer must only detach and ignore Exception",
                    ));
                }
                if fields.iter().any(|field| field.name == name) {
                    return Err(module.diagnostic(
                        method,
                        &format!("a method cannot replace fixed field {name:?}"),
                    ));
                }
                defines_equality |= name == "__eq__";
                defines_hash |= name == "__hash__";
                if abstract_method && abc {
                    concrete_methods.remove(name);
                } else {
                    concrete_methods.insert(name.to_owned());
                }
                let paired_key = matches!(name, "__hash__" | "__eq__")
                    && (slot_root || fresh_key_slots || implements_key_pair || replaces_key_pair)
                    && dataclass.is_none()
                    && !module.bundled
                    && !is_enum
                    && !exception_layout
                    && ["__hash__", "__eq__"].iter().all(|&slot| {
                        node.body.iter().any(|item|
                        matches!(item, ast::Stmt::FunctionDef(f) if f.name.as_str() == slot))
                    });
                // An explicit hash on a mutable dataclass replaces the
                // generated unhashable slot. It does not make its fields
                // suitable as structural dictionary keys.
                let dataclass_hash = name == "__hash__"
                    && dataclass.is_some_and(|d| d.eq && !d.frozen && !d.value_struct)
                    && base.is_none()
                    && !module.bundled;
                if paired_key || dataclass_hash {
                    let count = if name == "__eq__" { 2 } else { 1 };
                    if method.is_async
                        || !method.decorator_list.is_empty()
                        || method.parameters.len() != count
                        || method.parameters.args.len() + method.parameters.posonlyargs.len()
                            != count
                        || method
                            .parameters
                            .iter_non_variadic_params()
                            .any(|p| p.default.is_some())
                        || !method.returns.as_deref().is_some_and(|ty| {
                            graph.reads_builtin(
                                definition.module,
                                ty,
                                if count == 1 { "int" } else { "bool" },
                            )
                        })
                        || (count == 2
                            && !method
                                .parameters
                                .iter_non_variadic_params()
                                .nth(1)
                                .and_then(|p| p.annotation())
                                .is_some_and(|ty| {
                                    graph.reads_builtin(definition.module, ty, "object")
                                }))
                    {
                        let message = if dataclass_hash {
                            "an explicit dataclass hash requires def __hash__(self) -> int"
                        } else {
                            "expected typed instance hash and object equality slots"
                        };
                        return Err(module.diagnostic(method, message));
                    }
                }
                if name == "__new__"
                    && slot_root
                    && dataclass.is_none()
                    && let Some(guard) =
                        inheritance::allocation_guard(graph, definition, node, method)
                {
                    if !names.insert(name.to_owned()) {
                        return Err(module.diagnostic(method, "duplicate __new__ method"));
                    }
                    allocation_guard = Some(guard);
                    class_bindings.insert(name.to_owned());
                    continue;
                }
                if name == "__getattr__"
                    && slot_root
                    && !graph.is_http_handler(definition)
                    && let Some(target) =
                        inheritance::attribute_delegate(graph, definition.module, method)
                {
                    if !names.insert(name.to_owned()) {
                        return Err(module.diagnostic(method, "duplicate __getattr__ method"));
                    }
                    // Missing attributes are lowered at each use. An explicit
                    // dynamic call to the special method stays unsupported.
                    delegate_name = Some(target);
                    class_bindings.insert(name.to_owned());
                    continue;
                }
                if !method.decorator_list.is_empty()
                    && private.is_none()
                    && !exception_layout
                    && !is_enum
                    && dataclass.is_none()
                    && parents[1].is_none()
                    && !class_bindings.contains(name)
                    && let Some((_, parent)) = base
                    && parent.dataclass.is_none()
                    && let Some(message) = inheritance::deprecated_forward(
                        graph,
                        definition.module,
                        node,
                        &class_bindings,
                        method,
                        parent,
                    )
                {
                    class_bindings.insert(name.to_owned());
                    abstract_methods.remove(name);
                    deprecated_forwards.insert(name.to_owned(), message);
                    continue;
                }
                let omitted = !abstract_method && !graph.includes_method(definition.module, method);
                // A special method can affect operations that never spell out its name.
                // Validate the slot on live source classes even if its body is unused.
                if omitted
                    && (!ruff_python_ast::helpers::is_dunder(name)
                        || module.bundled
                        || graph.initialization_only(definition))
                {
                    abstract_methods.remove(name);
                    continue;
                }
                if method.type_params.is_some() {
                    return Err(module.diagnostic(method, "method type parameters are unsupported"));
                }
                // Only ABCMeta enforces abstract methods. On an ordinary
                // class the decorated function remains callable.
                if abstract_method && abc {
                    if private.is_some() || (name.starts_with("__") && !name.ends_with("__")) {
                        return Err(module.diagnostic(
                            method,
                            "a private abstract method requires name mangling",
                        ));
                    }
                    if !crate::modules::inert_defaults(&method.parameters) {
                        return Err(module.diagnostic(
                            method,
                            "an abstract method default requires executable initialization",
                        ));
                    }
                    if !abstract_declaration(method) {
                        return Err(module.diagnostic(
                            method,
                            "an abstract record method must be a declaration on an ABC",
                        ));
                    }
                    if method.decorator_list.len() == 2 {
                        abstract_properties.insert(name.to_owned(), false);
                    }
                    abstract_methods.insert(name.to_owned());
                    if !names.insert(name.to_owned()) {
                        return Err(module.diagnostic(method, "duplicate abstract method"));
                    }
                    class_bindings.insert(name.to_owned());
                    continue;
                } else {
                    abstract_methods.remove(name);
                }
                if omitted && name == "__eq__" && dataclass.is_some_and(|d| d.eq) {
                    if !names.insert(name.to_owned()) {
                        return Err(module.diagnostic(method, "duplicate __eq__ method"));
                    }
                    custom_eq = Some(capture_method(method));
                    class_bindings.insert(name.to_owned());
                    continue;
                }
                if name == "__hash__" && !paired_key && !dataclass_hash {
                    if hash.is_some() || !dataclass.is_some_and(|d| d.frozen && d.eq) {
                        return Err(module.diagnostic(
                            method,
                            "a custom hash requires a frozen equality dataclass",
                        ));
                    }
                    hash = Some(method);
                    names.insert(name.to_owned());
                    class_bindings.insert(name.to_owned());
                    continue;
                }
                if is_enum && (name.starts_with('_') || matches!(name, "name" | "value")) {
                    return Err(module.diagnostic(
                        method,
                        "StrEnum methods cannot override member metadata or special behavior",
                    ));
                }
                if matches!(name, "__dir__" | "__del__" | "__aiter__" | "__hash__")
                    && !paired_key
                    && !dataclass_hash
                    && !detach_finalizer
                {
                    return Err(module.diagnostic(
                        method,
                        &format!("custom {name} is unsupported on a fixed-layout class"),
                    ));
                }
                let arithmetic = matches!(
                    name,
                    "__add__" | "__sub__" | "__mul__" | "__radd__" | "__rsub__" | "__rmul__"
                );
                let binary_protocol = (arithmetic || matches!(
                    name,
                    "__iadd__" | "__and__" | "__iand__" | "__eq__" | "__ne__"
                )) && !paired_key
                    && (name != "__ne__" || ordering_layout)
                    && !module.bundled
                    // Dataclasses may supply arithmetic slots without changing
                    // the generated equality and hashing contract.
                    && (dataclass.is_none() || !matches!(name, "__eq__" | "__ne__"))
                    && !is_enum
                    && !exception_layout
                    && !method.is_async
                    && method.decorator_list.is_empty()
                    && method.parameters.len() == 2
                    && method.parameters.args.len() + method.parameters.posonlyargs.len() == 2
                    && method
                        .parameters
                        .iter_non_variadic_params()
                        .all(|p| p.default.is_none())
                    && (arithmetic || method
                        .parameters
                        .iter_non_variadic_params()
                        .nth(1)
                        .and_then(|p| p.annotation())
                        .is_some_and(|annotation| {
                            !matches!(name, "__eq__" | "__ne__")
                                || (name == "__ne__"
                                    && graph.resolve_type(definition.module, annotation)
                                        == Some(Binding::Definition(definition)))
                                || graph.reads_builtin(definition.module, annotation, "object")
                                || graph.resolve_type(definition.module, annotation)
                                    == Some(Binding::Intrinsic(Intrinsic::Any))
                        })
                    && method.returns.as_deref().is_some_and(|ty| {
                        (name != "__eq__"
                            || matches!(ty, ast::Expr::Name(n) if n.id.as_str() == "bool"))
                            && (name != "__ne__"
                                || graph.reads_builtin(definition.module, ty, "bool"))
                    }));
                // A fresh implicit memo is local to one deep copy. A hook
                // that never observes it cannot expose pending memo entries.
                let deepcopy = name == "__deepcopy__" && !method.is_async
                    && method.decorator_list.is_empty() && method.returns.is_some()
                    && method.parameters.len() == 2
                    && method.parameters.args.len() + method.parameters.posonlyargs.len() == 2
                    && method.parameters.iter_non_variadic_params().all(|p| p.default.is_none())
                    && method.parameters.iter_non_variadic_params().nth(1).is_some_and(|memo| {
                        memo.annotation().is_some_and(|ty| graph.reads_builtin(definition.module, ty, "object")
                          || graph.resolve_type(definition.module, ty) == Some(Binding::Intrinsic(Intrinsic::Any)))
                        && !ast::helpers::any_over_body(&method.body, |e| matches!(e, ast::Expr::Name(n)
                          if n.id == memo.name().as_str() || matches!(n.id.as_str(), "locals" | "vars" | "eval" | "exec")))
                    });
                let unary_protocol = matches!(
                    name,
                    "__str__"
                        | "__repr__"
                        | "__bool__"
                        | "__int__"
                        | "__float__"
                        | "__index__"
                        | "__iter__"
                        | "__next__"
                        | "__copy__"
                ) || (name == "__len__"
                    && (mapping
                        || method.returns.is_none()
                        || matches!(
                            method.returns.as_deref(), Some(ast::Expr::Name(n)) if matches!(n.id.as_str(), "int" | "bool")
                        )));
                let ordering_slot = ordering_layout
                    && !is_enum
                    && dataclass.is_none()
                    && matches!(name, "__lt__" | "__le__" | "__gt__" | "__ge__")
                    && !method.is_async
                    && method.decorator_list.is_empty()
                    && method.parameters.len() == 2
                    && method.parameters.args.len() + method.parameters.posonlyargs.len() == 2
                    && method
                        .parameters
                        .iter_non_variadic_params()
                        .all(|p| p.default.is_none())
                    && method.returns.is_some();
                if name.starts_with("__")
                    && !ordering_slot
                    && !matches!(
                        name,
                        "__init__" | "__call__" | "__fspath__" | "__getitem__" | "__setitem__"
                    )
                    && !(name == "__getattr__" && graph.is_http_handler(definition))
                    && !detach_finalizer
                    && !(matches!(name, "__lt__" | "__gt__") && dataclass.is_some())
                    && !paired_key
                    && !dataclass_hash
                    && !binary_protocol
                    && !deepcopy
                    && !(direct_state
                        && direct_record_protocol(method))
                    && !unary_protocol
                    && !context_method(name)
                    && name != "__contains__"
                    // Only a generated dataclass initializer calls this
                    // hook implicitly. An ordinary class may call it itself.
                    && !(name == "__post_init__" && (dataclass.is_some() || (!is_enum && !exception_layout)))
                {
                    return Err(module.diagnostic(
                        method,
                        &format!("unsupported special method on a fixed-layout class ({name})"),
                    ));
                }
                if omitted {
                    continue;
                }
                let kind = if abstract_method {
                    MethodKind::Instance
                } else {
                    method_kind(graph, definition.module, method, &class_bindings)?
                };
                if matches!(name, "__lt__" | "__gt__" | "__le__" | "__ge__")
                    && (kind != MethodKind::Instance
                        || method.parameters.len() != 2
                        || method.parameters.posonlyargs.len() + method.parameters.args.len() != 2)
                {
                    return Err(module
                        .diagnostic(method, "ordering requires self and one positional operand"));
                }
                if name == "__call__" && kind != MethodKind::Instance {
                    return Err(module.diagnostic(
                        method,
                        "a fixed callable record requires an instance __call__ method",
                    ));
                }
                if name == "__contains__"
                    && (kind != MethodKind::Instance
                        || method.is_async
                        || method.parameters.len() != 2
                        || method.parameters.posonlyargs.len() + method.parameters.args.len() != 2)
                {
                    return Err(module.diagnostic(
                        method,
                        "__contains__ requires a synchronous instance method with self and one positional operand",
                    ));
                }
                if name == "__setitem__"
                    && (kind != MethodKind::Instance
                        || method.parameters.len() != 3
                        || method.parameters.posonlyargs.len() + method.parameters.args.len() != 3)
                {
                    return Err(
                        module.diagnostic(method, "__setitem__ requires self, key and value")
                    );
                }
                if kind == MethodKind::PropertySetter {
                    let mut accessors = methods
                        .iter()
                        .zip(&method_kinds)
                        .filter(|(m, _)| m.name.as_str() == name);
                    let getter = accessors.next().is_some_and(|(m, kind)| {
                        *kind == MethodKind::Property
                            && !m.decorator_list.iter().any(|d| {
                                graph.resolve(definition.module, &d.expression)
                                    == Some(Binding::Intrinsic(Intrinsic::CachedProperty))
                            })
                    });
                    if !getter || accessors.next().is_some() {
                        return Err(module
                            .diagnostic(method, "a property setter needs its preceding getter"));
                    }
                } else if !names.insert(name.to_owned()) {
                    return Err(
                        module.diagnostic(method, &format!("duplicate class member {name:?}"))
                    );
                }
                let first = method
                    .parameters
                    .posonlyargs
                    .first()
                    .or_else(|| method.parameters.args.first());
                // Python binds an instance or class to the first positional
                // parameter. Its spelling participates in normal local lookup.
                if kind != MethodKind::Static && first.is_none() {
                    return Err(
                        module.diagnostic(method, "this method needs a positional receiver")
                    );
                }
                if kind == MethodKind::Property
                    && (method.parameters.len() != 1 || first.unwrap().default.is_some())
                {
                    return Err(module.diagnostic(method, "a property getter must take only self"));
                }
                if kind == MethodKind::PropertySetter
                    && (method.parameters.posonlyargs.len() + method.parameters.args.len() != 2
                        || method.parameters.len() != 2)
                {
                    return Err(
                        module.diagnostic(method, "a property setter must take self and a value")
                    );
                }
                if name == "__next__"
                    && (method.is_async
                        || method.returns.is_none()
                        || !method.decorator_list.is_empty()
                        || imre_ast::code_flags::is_generator(&method.body))
                {
                    return Err(module.diagnostic(
                        method,
                        "__next__ requires a synchronous instance method with a declared item type",
                    ));
                }
                if (unary_protocol || name == "__post_init__")
                    && (kind != MethodKind::Instance
                        || method.parameters.len() != 1
                        || first.is_none_or(|parameter| parameter.default.is_some()))
                {
                    return Err(module.diagnostic(
                        method,
                        &format!("{name} must be an instance method taking only self"),
                    ));
                }
                if name == "__init__" {
                    if kind != MethodKind::Instance {
                        return Err(
                            module.diagnostic(method, "__init__ must be an instance method")
                        );
                    }
                    initializer = Some(methods.len());
                }
                let mut binding = ClassMethod {
                    name: method.name.clone(),
                    function: capture_method(method),
                };
                if (binary_protocol || paired_key)
                    && name == "__eq__"
                    && let Some((index, result)) =
                        equality_class_guard(graph, definition.module, method)
                {
                    graph.checked_equality_decline(definition.module, result);
                    binding.function.make_mut().body.remove(index);
                }
                if name == "__init__" && forwarder.is_none() {
                    inheritance::trim_failed_init(graph, definition.module, &mut binding.function);
                    if base.is_some() {
                        inheritance::normalize_super(
                            graph,
                            definition,
                            node,
                            &mut binding.function,
                        );
                    }
                }
                if let Some(private) = private.as_deref() {
                    binding.name.id = private.into();
                }
                if forwarder.is_some()
                    || ast::helpers::any_over_body(&method.body, |expr| {
                        matches!(expr, ast::Expr::Attribute(attr)
                        if ruff_python_stdlib::identifiers::is_mangled_private(attr.attr.as_str()))
                    })
                {
                    mangle_fields(node.name.as_str(), binding.function.make_mut(), |_| true);
                }
                methods.push(binding);
                method_kinds.push(kind);
                class_bindings.insert(name.to_owned());
            }
            // Resolve an in-class reflected slot alias to the method already
            // bound here. No function object or runtime lookup is needed.
            ast::Stmt::Assign(assign)
                if let [ast::Expr::Name(name)] = assign.targets.as_slice()
                    && let Some(rhs) = assign.value.as_name_expr()
                    && matches!(
                        (name.id.as_str(), rhs.id.as_str()),
                        ("__rmul__", "__mul__") | ("__radd__", "__add__") | ("__rsub__", "__sub__")
                    )
                    && class_bindings.contains(rhs.id.as_str())
                    && let Some((method, MethodKind::Instance)) = methods
                        .iter()
                        .zip(&method_kinds)
                        .find(|(item, _)| item.name.as_str() == rhs.id.as_str()) =>
            {
                let member = name.id.to_string();
                if !names.insert(member.clone()) {
                    return Err(module.diagnostic(name, "duplicate reflected method"));
                }
                methods.push(ClassMethod {
                    name: ast::Identifier::new(name.id.as_str(), name.range),
                    function: method.function.clone(),
                });
                method_kinds.push(MethodKind::Instance);
                concrete_methods.insert(member.clone());
                class_bindings.insert(member);
            }
            ast::Stmt::Assign(assign)
                if let [ast::Expr::Name(name)] = assign.targets.as_slice()
                    && !class_bindings.contains("property")
                    && let Some(accessors) =
                        property_accessors(graph, definition.module, &assign.value) =>
            {
                if !names.insert(name.id.to_string()) {
                    return Err(module.diagnostic(name, "duplicate property binding"));
                }
                concrete_methods.insert(name.id.to_string());
                for (index, operand) in accessors.iter().enumerate() {
                    let Some(accessor) = operand.as_name_expr() else {
                        if index == 0 {
                            return Err(module.diagnostic(
                                operand,
                                "a native property requires a getter defined in this class",
                            ));
                        }
                        continue;
                    };
                    let accessor = accessor.id.as_str();
                    let (kind, arity) = if index == 0 {
                        (MethodKind::Property, 1)
                    } else {
                        (MethodKind::PropertySetter, 2)
                    };
                    let Some((method, _)) = methods
                        .iter()
                        .zip(&method_kinds)
                        .find(|(m, k)| m.name.as_str() == accessor && **k == MethodKind::Instance)
                    else {
                        return Err(module.diagnostic(
                            assign,
                            "property accessors must be preceding instance methods",
                        ));
                    };
                    if method.parameters.len() != arity
                        || method.parameters.posonlyargs.len() + method.parameters.args.len()
                            != arity
                    {
                        return Err(module.diagnostic(
                            assign,
                            "property accessor has the wrong number of positional parameters",
                        ));
                    }
                    methods.push(ClassMethod {
                        name: ast::Identifier::new(name.id.as_str(), name.range),
                        function: method.function.clone(),
                    });
                    method_kinds.push(kind);
                }
                class_bindings.insert(name.id.to_string());
            }
            ast::Stmt::Assign(assign)
                if dataclass.is_some()
                    && (slot_root || dataclass_extension)
                    && matches!(assign.targets.as_slice(), [ast::Expr::Name(name)] if name.id == "__slots__")
                    && let ast::Expr::List(list) = assign.value.as_ref() =>
            {
                // type.__new__ reads these strings once. Later mutations
                // affect the visible class list, never the slot descriptors.
                let mut seen = HashSet::new();
                let slots: Option<Vec<_>> = list
                    .elts
                    .iter()
                    .map(|item| {
                        let text = item.as_string_literal_expr()?.value.to_str();
                        (public_slot(text) && seen.insert(text)).then(|| text.to_owned())
                    })
                    .collect();
                let Some(slots) =
                    slots.filter(|s| !s.is_empty() && names.insert("__slots__".to_owned()))
                else {
                    return Err(module.diagnostic(
                        assign,
                        "dataclass slot lists require unique literal public field names",
                    ));
                };
                fixed_slots = Some(slots);
                class_bindings.insert("__slots__".to_owned());
                static_bindings.insert(
                    "__slots__".to_owned(),
                    ClassValue::Runtime {
                        owner: definition,
                        ordinal,
                    },
                );
            }
            ast::Stmt::Assign(assign)
                if let [ast::Expr::Name(name)] = assign.targets.as_slice()
                    && let Some(binding) = constants::value(
                        graph,
                        definition,
                        ordinal,
                        &assign.value,
                        &class_bindings,
                        &static_bindings,
                    )?
                    // Named exceptions use exception_aliases so subclasses can
                    // override a ClassVar[type[Exception]] constructor.
                    .filter(|value| match value {
                        ClassValue::Binding(Binding::Definition(id)) => {
                            !exceptions.contains_key(id)
                        }
                        _ => true,
                    })
                    .or_else(|| exception_integer.map(ClassValue::ExceptionInteger))
                    .or_else(|| {
                        (dataclass.is_none()
                            && !exception_layout
                            && constants::runtime_expression(&assign.value)
                            && exceptions::alias(
                                graph,
                                definition.module,
                                &assign.value,
                                exceptions,
                            )
                            .is_none())
                        .then_some(ClassValue::Runtime {
                            owner: definition,
                            ordinal,
                        })
                    }) =>
            {
                let member = name.id.as_str();
                let protocol = context_method(member);
                let literal_slots = (member == "__slots__"
                    && (slot_root || positional_payload || inherited_slots || extends_empty_slots)
                    && matches!(&*assign.value, ast::Expr::Tuple(_)))
                .then(|| literal_fixed_slots(&binding))
                .flatten();
                let slots = empty_slots(member, &assign.value) || literal_slots.is_some();
                // The tuple is ordinary class data. Its names are resolved on
                // the subject only at a positional pattern, never here.
                let match_args = member == "__match_args__"
                    && assign.value.is_tuple_expr()
                    && (matches!(&binding, ClassValue::Strings { values, .. } if values.is_empty())
                        || literal_fixed_slots(&binding).is_some());
                if !names.insert(member.to_owned())
                    || (member.starts_with("__")
                        && member != "__doc__"
                        && !(member == "__name__" && matches!(binding, ClassValue::String(_)))
                        && !protocol
                        && !slots
                        && !match_args)
                    || base.is_some_and(|(_, b)| {
                        b.fields.iter().any(|f| f.name == member)
                            || (!protocol && b.concrete_methods.contains(member))
                            || b.exception_aliases.contains_key(member)
                    })
                {
                    return Err(
                        module.diagnostic(name, "duplicate or reserved static class binding")
                    );
                }
                if slots && dataclass.is_some() && !slot_root && !dataclass_extension {
                    return Err(module.diagnostic(
                        name,
                        "explicit dataclass slots require a root class without generated slots",
                    ));
                }
                empty_declaration |= empty_slots(member, &assign.value);
                if let Some(values) = literal_slots {
                    fixed_slots = Some(values.to_vec());
                } else if (inherited_slots || dataclass.is_some())
                    && empty_slots(member, &assign.value)
                {
                    fixed_slots = Some(Vec::new());
                }
                class_bindings.insert(member.to_owned());
                static_bindings.insert(name.id.to_string(), binding);
            }
            ast::Stmt::Assign(assign)
                if let [ast::Expr::Name(name)] = assign.targets.as_slice()
                    && let Some(target) =
                        exceptions::alias(graph, definition.module, &assign.value, exceptions) =>
            {
                if !names.insert(name.id.to_string()) {
                    return Err(module.diagnostic(name, "duplicate class binding"));
                }
                class_bindings.insert(name.id.to_string());
                exception_aliases.insert(name.id.to_string(), target);
            }
            ast::Stmt::Assign(assign) if assign.targets.len() > 1 => {
                return Err(module.diagnostic(
                    assign,
                    "chained class assignments are unsupported. Assign each binding separately",
                ));
            }
            ast::Stmt::Expr(value) if matches!(&*value.value, ast::Expr::StringLiteral(_)) => {}
            ast::Stmt::ClassDef(nested) => {
                return Err(module.diagnostic(
                    nested,
                    "nested classes are unsupported. Move the class definition to module scope",
                ));
            }
            ast::Stmt::Pass(_) => {}
            ast::Stmt::If(branch)
                if branch
                    .body
                    .iter()
                    .chain(branch.elif_else_clauses.iter().flat_map(|arm| &arm.body))
                    .all(|statement| {
                        matches!(statement, ast::Stmt::FunctionDef(method)
                        if !method.is_async && method.type_params.is_none())
                    }) =>
            {
                return Err(module.diagnostic(branch, "conditional method definitions are unsupported. Move the condition into the method"));
            }
            _ => {
                return Err(module.diagnostic(
                    statement,
                    "class bodies support field declarations, plain data assignments, methods, pass, and docstrings; annotated field defaults require @dataclass",
                ));
            }
        }
        // Every accepted plain assignment binds a concrete class attribute,
        // including property() and exception constructor aliases.
        if matches!(statement, ast::Stmt::Assign(_))
            && let Some(name) = member
        {
            abstract_methods.remove(name);
        }
    }
    if static_bindings.contains_key("__match_args__")
        && (dataclass.is_some() || is_enum || exception_layout || parents[1].is_some())
    {
        return Err(module.diagnostic(
            node,
            "explicit match arguments require an ordinary single-base record",
        ));
    }
    // Python installs the same sentinel for an ordinary class defining
    // equality but no hash. Keep this separate from callable hash slots.
    if (slot_root || fresh_key_slots || inherited_hash)
        && dataclass.is_none()
        && defines_equality
        && !defines_hash
        && !class_bindings.contains("__hash__")
    {
        // Block the descriptor inheritance pass below from restoring
        // the method after installing the subclass's own None entry.
        names.insert("__hash__".into());
        concrete_methods.remove("__hash__");
        static_bindings.insert("__hash__".into(), ClassValue::DisabledHash);
    }
    if (dataclass.is_some() || parents[1].is_some())
        && matches!(
            static_bindings.get("__hash__"),
            Some(ClassValue::DisabledHash)
        )
    {
        return Err(module.diagnostic(
            node,
            "an inherited disabled hash requires an ordinary single-base class",
        ));
    }
    // A dataclass updates abstract methods after installing its generated attributes.
    if let Some(options) = dataclass
        && abstract_methods.iter().any(|name| match name.as_str() {
            "__init__" => options.init,
            "__repr__" => options.repr,
            "__eq__" | "__hash__" => options.eq,
            "__setattr__" | "__delattr__" => options.frozen,
            "__slots__" => options.slots,
            "__getstate__" | "__setstate__" => options.frozen && options.slots,
            "__match_args__" | "__replace__" | "__dataclass_fields__" | "__dataclass_params__" => {
                true
            }
            _ => false,
        })
    {
        return Err(module.diagnostic(node, "a dataclass-generated override of an abstract method requires native class construction"));
    }
    let mut method_origins = vec![definition; methods.len()];
    if let Some(method) = hash
        && !record_hash::toml_fields(method, &fields, graph, definition.module)
    {
        return Err(module.diagnostic(
            method,
            "a frozen custom hash must hash a TOML serialization of its exact ordered JSON fields",
        ));
    }
    let inherited_fields = base.map_or(&[][..], |(_, base)| base.fields.as_slice());
    if let Some(plan) = &forwarder {
        let annotation = ruff_python_parser::parse_expression("object")
            .expect("static annotation")
            .expr()
            .clone();
        for (name, _) in &plan.stores {
            if !fields.iter().any(|field| &field.name == name) {
                fields.push(Field {
                    module: definition.module,
                    name: name.clone(),
                    ty: annotation.clone().into(),
                    weak_proxy: false,
                    default: None,
                    kw_only: false,
                    repr: true,
                    compare: true,
                });
            }
        }
    }
    let mut captures = captures::Captures::default();
    if base.is_some_and(|(_, parent)| !parent.callback_fields.is_empty()) {
        return Err(module.diagnostic(
            node,
            "a bound initializer callback requires a sealed receiver",
        ));
    }
    let constructor_fields = !is_enum && dataclass.is_none();
    if constructor_fields && let Some(init) = initializer {
        let infer = fields.len() == inherited_fields.len();
        inheritance::annotated_fields(graph, definition.module, &methods[init], &mut fields);
        if !exception_layout {
            inheritance::hook_annotations(definition.module, &methods[init], &methods, &mut fields);
        }
        if infer {
            init_mappings::infer(graph, definition.module, init, &mut methods, &mut fields);
            inheritance::reserve_fields(definition.module, &methods[init], &mut fields);
            if !exception_layout
                && fixed_slots.is_none()
                && !value_struct
                && !abc
                && node.decorator_list.is_empty()
                && method_origins[init] == definition
                && let Some(plan) = captures::Captures::discover(
                    graph,
                    definition,
                    &methods[init],
                    &methods,
                    &method_kinds,
                    &method_origins,
                )
                && plan.slots.keys().all(|name| {
                    !class_bindings.contains(name) && !fields.iter().any(|f| &f.name == name)
                })
            {
                // The field order belongs to the program, never to hash iteration.
                let mut slots: Vec<_> = plan.slots.iter().collect();
                slots.sort_by_key(|(_, range)| range.start());
                for (name, &range) in slots {
                    fields.push(Field {
                        module: definition.module,
                        name: name.clone(),
                        ty: FieldType::InitialStore(range),
                        weak_proxy: false,
                        default: None,
                        kw_only: false,
                        repr: true,
                        compare: true,
                    });
                }
                captures = plan;
            }
            if let Some(slots) = &fixed_slots {
                inheritance::branch_slots(definition.module, &methods[init], slots, &mut fields);
            }
            // A write to inherited or local class data creates an instance shadow.
            fields.retain(|f| {
                !matches!(
                    static_bindings.get(&f.name),
                    Some(ClassValue::Runtime { .. })
                )
            });
        }
        if base.is_none()
            && parents[1].is_none()
            && fixed_slots.is_none()
            && forwarder.is_none()
            && !value_struct
            && !abc
            && !exception_layout
            && delegate_name.is_none()
            && stream_base.is_none()
            && node.decorator_list.is_empty()
            && allocation_guard.is_none()
        {
            inheritance::unpacked_fields(
                definition.module,
                &methods[init],
                &methods,
                &class_bindings,
                &mut fields,
            );
        }
    }
    let attribute_delegate = delegate_name
        .map(|target| match target {
            AttributeDelegate::Field(name) => fields
                .iter()
                .position(|f| f.name == name && !f.weak_proxy)
                .map(AttributeDelegate::Field)
                .ok_or_else(|| {
                    module.diagnostic(
                        node,
                        "__getattr__ must delegate to an initialized instance field",
                    )
                }),
            AttributeDelegate::Method(name) => {
                if !node.body.iter().any(|stmt| {
                    matches!(stmt, ast::Stmt::FunctionDef(f)
                        if f.name.as_str() == name && !name.starts_with("__")
                            && !f.is_async && f.decorator_list.is_empty()
                            && f.type_params.is_none() && f.parameters.len() == 1
                            && f.parameters.args.len() + f.parameters.posonlyargs.len() == 1)
                }) {
                    return Err(module.diagnostic(
                        node,
                        "__getattr__ requires a plain zero-argument instance method",
                    ));
                }
                Ok(AttributeDelegate::Method(name))
            }
        })
        .transpose()?;
    if let Some(stream) = stream_base {
        if !node.decorator_list.is_empty() || initializer.is_none() || fixed_slots.is_some() {
            return Err(module.diagnostic(
                node,
                "a text stream subclass needs a plain class and explicit initializer",
            ));
        }
        text_streams::validate_members(module, node, &fields, &class_bindings, &concrete_methods)?;
        fields.insert(
            0,
            Field {
                module: definition.module,
                name: TEXT_WRAPPER_SLOT.to_owned(),
                ty: stream.clone().into(),
                weak_proxy: false,
                default: None,
                kw_only: false,
                repr: false,
                compare: false,
            },
        );
    }
    // Compute this before the reachable-only reuse of an inherited
    // layout. Explicit slots here have already excluded special names.
    let slots_only = !is_enum
        && !exception_layout
        && stream_base.is_none()
        && (empty_declaration || fixed_slots.is_some() || dataclass.is_some_and(|d| d.slots))
        && parents
            .iter()
            .flatten()
            .all(|(_, parent)| parent.slots_only);
    if slots_only && empty_declaration && fields.len() != inherited_fields.len() {
        return Err(module.diagnostic(
            node,
            "empty __slots__ cannot introduce instance fields without an inherited dictionary",
        ));
    }
    if inherited_slots && fixed_slots.is_none() {
        // A closed program may reuse the inherited initializer and all
        // its storage. No new field is established here. Keep the actual
        // inherited __slots__ value and the layout checks for descendants.
        // As on other fixed classes, dynamic dictionary access is rejected.
        if graph.reachable_only()
            && fields.len() == inherited_fields.len()
            && dataclass.is_none()
            && initializer.is_none()
            && !class_bindings.contains("__slots__")
        {
            fixed_slots = Some(Vec::new());
        } else {
            return Err(module.diagnostic(
                node,
                "a subclass of a fixed slotted class requires its own literal __slots__ tuple",
            ));
        }
    }
    if let Some(slots) = &fixed_slots {
        // An inherited descriptor keeps the same prefix offset. Reusing
        // its name in __slots__ would create a distinct Python descriptor.
        let offset = if inherited_slots {
            inherited_fields.len()
        } else {
            0
        };
        let own_fields = fields.get(offset..).unwrap_or_default();
        if slots.len() != own_fields.len()
            || slots.iter().any(|name| {
                !own_fields.iter().any(|field| &field.name == name)
                    || inherited_fields.iter().any(|field| &field.name == name)
                    || class_bindings.contains(name)
                    || base.is_some_and(|(_, parent)| parent.concrete_methods.contains(name))
            })
        {
            return Err(module.diagnostic(node, "fixed slots must exactly match the class's initialized fields and cannot conflict with class members"));
        }
    }
    if fields
        .iter()
        .any(|field| static_bindings.contains_key(&field.name))
    {
        return Err(module.diagnostic(
            node,
            "an instance field cannot shadow a fixed class binding",
        ));
    }
    if value_struct && fields.is_empty() {
        return Err(module.diagnostic(node, "imre.struct needs at least one field"));
    }
    let generated_initializer =
        initializer.is_none() && dataclass.is_some_and(|options| options.init);
    let guarded_parent = base.is_some_and(|(_, parent)| parent.allocation_guard.is_some());
    if guarded_parent && (parents[1].is_some() || initializer.is_none() && !generated_initializer) {
        return Err(module.diagnostic(
            node,
            "a subclass of a guarded allocator requires its own initializer and a single base",
        ));
    }
    // An annotation in a plain subclass does not create an attribute
    // and cannot prevent an inherited __init__ from running. New names
    // need checked presence even after the constructor returns normally.
    // Plain annotations do not initialize instance data. With object.__init__
    // the default constructor creates an instance with every field absent.
    let implicit_annotations = initializer.is_none()
        && !fields.is_empty()
        && base.is_none()
        && parents[1].is_none()
        && constructor_fields
        && !abc
        && !exception_layout
        && !value_struct
        && stream_base.is_none()
        && fixed_slots.is_none()
        && attribute_delegate.is_none()
        && allocation_guard.is_none()
        && forwarder.is_none()
        && node.decorator_list.is_empty()
        && fields.iter().all(|field| {
            matches!(field.ty, FieldType::Annotation(_))
                && field.default.is_none()
                && !field.weak_proxy
                && !field.name.starts_with("__")
        });
    let inherited_annotations = initializer.is_none()
        && base.is_some_and(|(_, parent)| {
            parent.initializer.is_some()
                && fields.len() > parent.fields.len()
                && parent.dataclass.is_none()
                && !parent.fixed_slots
                && !parent.abc
                && !parent.mapping
                && !parent.context_manager
                // All new fields have presence guards even if the inherited
                // initializer publishes the receiver before returning.
                && parent.attribute_delegate.is_none()
        })
        && parents[1].is_none()
        && !is_enum
        && !exception_layout
        && !value_struct
        && !abc
        && fixed_slots.is_none()
        && attribute_delegate.is_none()
        && dataclass.is_none()
        && allocation_guard.is_none()
        && fields[inherited_fields.len()..].iter().all(|field| {
            matches!(field.ty, FieldType::Annotation(_))
                && field.default.is_none()
                && !field.weak_proxy
        });
    let initializer = if allocation_guard.is_some() {
        None
    } else if generated_initializer {
        let index = methods.len();
        methods.push(dataclasses::initializer(module, node, &fields)?.into());
        method_kinds.push(MethodKind::Instance);
        method_origins.push(definition);
        Some(index)
    } else if is_enum {
        if enum_members.as_ref().unwrap().values.is_empty() {
            return Err(module.diagnostic(node, "a StrEnum requires at least one declared member"));
        }
        None
    } else {
        if dataclass.is_some_and(|options| options.frozen) {
            return Err(
                module.diagnostic(node, "frozen dataclasses require a generated initializer")
            );
        }
        if initializer.is_some() {
            initializer
        } else if let Some((_, base)) = base
            && (fields.len() == base.fields.len() || inherited_annotations)
            && let Some(init) = base.initializer
        {
            let index = methods.len();
            methods.push(base.methods[init].clone());
            method_kinds.push(MethodKind::Instance);
            method_origins.push(base.method_origins[init]);
            Some(index)
        } else if fields.is_empty() || implicit_annotations {
            let index = methods.len();
            methods.push(dataclasses::initializer(module, node, &[])?.into());
            method_kinds.push(MethodKind::Instance);
            method_origins.push(definition);
            Some(index)
        } else {
            return Err(module.diagnostic(
                node,
                "a fixed class requires an explicit or generated __init__ method",
            ));
        }
    };
    let mut bases = Vec::new();
    for (position, (id, base)) in parents.into_iter().flatten().enumerate() {
        if position == 1 && !base.bases.is_empty() {
            // Both immediate parents have exactly the same tail. Python's
            // C3 merge places the second parent before that shared tail.
            debug_assert_eq!(&bases[1..], base.bases.as_slice());
            bases.insert(1, id);
        } else {
            bases.push(id);
            bases.extend_from_slice(&base.bases);
        }
        for (index, method) in base.methods.iter().enumerate() {
            if method.name.as_str() != "__init__" && !names.contains(method.name.as_str()) {
                if base.method_kinds[index] == MethodKind::Class
                    && !graph.inherits_class_method(definition, method.name.as_str())
                {
                    continue;
                }
                if position > 0 {
                    let name = method.name.as_str();
                    if methods.iter().any(|earlier| earlier.name.as_str() == name) {
                        continue;
                    }
                    if fields.iter().any(|field| field.name == name)
                        || static_bindings.contains_key(name)
                        || exception_aliases.contains_key(name)
                    {
                        return Err(module.diagnostic(
                            node,
                            "a mixin method conflicts with a fixed class member",
                        ));
                    }
                }
                methods.push(method.clone());
                method_kinds.push(base.method_kinds[index]);
                method_origins.push(base.method_origins[index]);
            }
        }
    }
    // The warning belongs to the selected descriptor. A real override
    // must not inherit it. A second parent could change super()'s target.
    for (_, parent) in parents.into_iter().flatten() {
        if !parent.deprecated_forwards.is_empty() && parents[1].is_some() {
            return Err(module.diagnostic(
                node,
                "a deprecated forwarding base requires single inheritance",
            ));
        }
        for (name, message) in &parent.deprecated_forwards {
            if !class_bindings.contains(name.as_str()) {
                deprecated_forwards.insert(name.clone(), message.clone());
            }
        }
    }
    for field in &fields {
        if matches!(field.ty, FieldType::InitialStore(_))
            && (field.name.starts_with("__") || concrete_methods.contains(&field.name))
        {
            return Err(graph.modules[field.module].diagnostic(
                &field.ty,
                "an inferred field cannot use a reserved name or shadow a method",
            ));
        }
    }
    // ABCMeta initializes a fresh registry, shadowing even an inherited class binding.
    if abc
        && (class_bindings.contains("_abc_impl")
            || static_bindings.contains_key("_abc_impl")
            || exception_aliases.contains_key("_abc_impl")
            || methods
                .iter()
                .any(|method| method.name.as_str() == "_abc_impl")
            || abstract_methods.contains("_abc_impl")
            || fields.iter().any(|field| {
                field.name == "_abc_impl" && matches!(field.default, Some(FieldDefault::Scalar(_)))
            }))
    {
        return Err(module.diagnostic(
            node,
            "the ABCMeta registry shadows the _abc_impl class binding",
        ));
    }
    let mut init_hooks = base
        .map(|(_, parent)| parent.init_hooks.clone())
        .unwrap_or_default();
    let hook_writes = |name: &str, site: init_hooks::Site<'_>| {
        init_hooks::method_writes(
            graph,
            &methods,
            &method_kinds,
            &method_origins,
            name,
            site,
            &captures,
        )
    };
    for (name, expected) in &init_hooks {
        if names.contains(name) {
            let actual = hook_writes(name, init_hooks::Site::Override(expected));
            if actual.transpose()?.as_ref() != Some(&expected.writes) {
                return Err(module.diagnostic(
                    node,
                    "an initializer hook override must initialize the same fields",
                ));
            }
        }
    }
    let mut value_hooks = base
        .map(|(_, parent)| parent.value_hooks.clone())
        .unwrap_or_default();
    let safe_value_hook = |name: &str, requirement: &init_hooks::ReadHook| {
        if parents[1].is_some()
            || fields.iter().any(|f| f.name == name)
            || exception_aliases.contains_key(name)
        {
            return false;
        }
        if let Some(value) = static_bindings.get(name) {
            return requirement.mode == ReadMode::Attribute
                && matches!(value, ClassValue::String(_));
        }
        if requirement.mode == ReadMode::CallGraph {
            return init_hooks::safe_calls(name, &requirement.fields, |target| {
                if abstract_methods.contains(target)
                    || deprecated_forwards.contains_key(target)
                    || static_bindings.contains_key(target)
                    || exception_aliases.contains_key(target)
                    || fields.iter().any(|f| f.name == target)
                {
                    return None;
                }
                let i = methods.iter().position(|m| m.name.as_str() == target)?;
                let origin = method_origins[i];
                if method_kinds[i] != MethodKind::Instance
                    || (origin != definition
                        && (names.contains(target)
                            || class_bindings.contains(target)
                            || node.body.iter().any(|s| {
                                matches!(s, ast::Stmt::FunctionDef(m)
                            if m.name.as_str() == target)
                            })))
                {
                    return None;
                }
                // Check the source definition, including decorators, even
                // when a different entry has pruned an unused overload.
                let ast::Stmt::ClassDef(owner) =
                    &graph.modules[origin.module].parsed.syntax().body[origin.statement]
                else {
                    return None;
                };
                let mut candidates = owner.body.iter().filter_map(|stmt| match stmt {
                    ast::Stmt::FunctionDef(f) if f.name.as_str() == target => Some(f),
                    _ => None,
                });
                let method = candidates.next()?;
                (method.range() == methods[i].range() && candidates.next().is_none())
                    .then_some(method)
            });
        }
        let unchanged = || {
            base.is_some_and(|(_, parent)| {
                parent.value_hooks.get(name).is_some_and(|old| {
                    old.mode == requirement.mode && old.fields.is_subset(&requirement.fields)
                })
            })
        };
        if deprecated_forwards.contains_key(name) {
            // The checked classmethod wrapper passes only the class and
            // the two original packs. No instance is exposed to the filter.
            return matches!(requirement.mode, ReadMode::Class(_)) && unchanged();
        }
        let mut local = node.body.iter().filter_map(|stmt| match stmt {
            ast::Stmt::FunctionDef(f) if f.name.as_str() == name => Some(f),
            _ => None,
        });
        if let Some(method) = local.next() {
            let class_level = matches!(requirement.mode, ReadMode::Static(_) | ReadMode::Class(_));
            let property = requirement.mode == ReadMode::Attribute;
            if class_level {
                let expected = if matches!(requirement.mode, ReadMode::Static(_)) {
                    MethodKind::Static
                } else {
                    MethodKind::Class
                };
                if method_kind(graph, definition.module, method, &class_bindings).ok()
                    != Some(expected)
                {
                    return false;
                }
            } else if property
                && !matches!(method.decorator_list.as_slice(), [d]
                    if graph.reads_builtin(definition.module, &d.expression, "property")
                    && !class_bindings.contains("property"))
            {
                return false;
            }
            // Invalid descriptor kinds must fail here. An unchecked method
            // can still be safe when all its actual reads are available.
            let checked = class_level
                || property
                || (abc && marked_abstract(method) && abstract_methods.contains(name));
            return local.next().is_none() && init_hooks::safe_reads(method, requirement, checked);
        }
        !names.contains(name) && !class_bindings.contains(name) && unchanged()
    };
    let mut base_exposes_self = base.is_some_and(|(_, parent)| parent.init_exposes_self);
    for (name, requirement) in &value_hooks {
        if !safe_value_hook(name, requirement) {
            if requirement.mode == ReadMode::Attribute {
                // The original read can happen inside a grandparent, before
                // even the immediate parent's additional fields exist. In
                // that case checking just this class's super call is too late.
                if inherited_fields
                    .iter()
                    .any(|f| !requirement.fields.contains(&f.name))
                {
                    return Err(module.diagnostic(
                        node,
                        "an initializer property override may expose uninitialized inherited fields",
                    ));
                }
                base_exposes_self = true;
                continue;
            }
            return Err(module.diagnostic(
                node,
                "an initializer value hook override must not observe self or change its parameters",
            ));
        }
    }
    if base.is_some_and(|(_, parent)| !parent.pending_slots.is_empty()) {
        return Err(module.diagnostic(
            node,
            "a class that publishes an incomplete slot layout cannot be subclassed",
        ));
    }
    let mut pending_slots = HashSet::new();
    if implicit_annotations || inherited_annotations {
        pending_slots.extend(
            fields[inherited_fields.len()..]
                .iter()
                .map(|field| field.name.clone()),
        );
    }
    // A plain class annotation creates no Python instance value. Keep
    // truly unwritten attributes behind a presence bit. Any store in the
    // class (even inside a helper, branch, or comprehension) keeps the
    // ordinary proof obligation. Never infer absence from one call graph.
    if !implicit_annotations
        && constructor_fields
        && initializer.is_some()
        && base.is_none()
        && parents[1].is_none()
        && !abc
        && !exception_layout
        && !value_struct
        && stream_base.is_none()
        && fixed_slots.is_none()
        && attribute_delegate.is_none()
        && allocation_guard.is_none()
        && forwarder.is_none()
        && node.decorator_list.is_empty()
    {
        pending_slots.extend(inheritance::unwritten_annotations(node, &fields));
    }
    let mut fresh_child_list = None;
    let mut init_exposes_self = base_exposes_self;
    if let Some(initializer) = initializer
        && method_origins[initializer] == definition
        // A proven forwarding exception constructor writes each field through its plan.
        && forwarder.is_none()
    {
        init_exposes_self |= check_initializer(
            graph,
            &methods[initializer],
            InitializerFields {
                fresh_child_list: &mut fresh_child_list,
                owner: definition,
                constructor_fields,
                exception_layout,
                pending_slots: &mut pending_slots,
                slotted: fixed_slots.is_some() && dataclass.is_none(),
                setters: methods
                    .iter()
                    .zip(&method_kinds)
                    .filter_map(|(method, kind)| {
                        (*kind == MethodKind::PropertySetter).then_some(method.name.as_str())
                    })
                    .collect(),
                declared: &fields,
                bindings: &static_bindings,
                inherited: if stream_base.is_some() {
                    &fields[..1]
                } else if generated_initializer || guarded_parent {
                    // No parent initializer exists. The subclass owns every
                    // store, including each inherited slot.
                    &[]
                } else {
                    inherited_fields
                },
                exposes_self: base_exposes_self,
            },
            &mut init_hooks,
            |call| {
                base.is_some_and(|(_, parent)| {
                    direct_base_init(
                        graph,
                        definition.module,
                        parent.definition,
                        &methods[initializer],
                        call,
                    )
                })
            },
            |name, ready| hook_writes(name, init_hooks::Site::Call(ready)),
            |name, mode, initialized| {
                let mut requirement = init_hooks::ReadHook {
                    mode,
                    fields: fields
                        .iter()
                        .filter(|f| initialized.contains(f.name.as_str()))
                        .map(|f| f.name.clone())
                        .collect(),
                };
                if let Some(old) = value_hooks.get(name) {
                    if old.mode != mode {
                        return false;
                    }
                    requirement.fields.retain(|n| old.fields.contains(n));
                }
                if !safe_value_hook(name, &requirement) {
                    return false;
                }
                value_hooks.insert(name.to_owned(), requirement);
                true
            },
        )?;
    }
    // An inherited generated method keeps the original root. A fresh
    // decoration uses the highest-priority user implementation, independent
    // of definition order. Explicit slots always take precedence at use.
    let mut ordering_root = base.and_then(|(_, parent)| parent.ordering_root);
    if total_ordering && ordering_root.is_none() {
        use ast::CmpOp::*;
        ordering_root = [
            ("__lt__", Lt),
            ("__le__", LtE),
            ("__gt__", Gt),
            ("__ge__", GtE),
        ]
        .into_iter()
        .find_map(|(name, op)| concrete_methods.contains(name).then_some(op));
        if ordering_root.is_none() {
            return Err(module.diagnostic(
                node,
                "functools.total_ordering requires a concrete comparison method",
            ));
        }
    }
    if ordering_root.is_some() && concrete_methods.contains("__ne__") {
        return Err(module.diagnostic(
            node,
            "generated ordering with explicit inequality requires the Python inequality slot",
        ));
    }
    Ok(Class {
        ordering_root,
        definition,
        skip_decorators,
        forwarder,
        positional_payload,
        name: node.name.as_str().to_owned(),
        value_hooks,
        init_hooks,
        callback_fields: captures.slots.into_keys().collect(),
        init_exposes_self,
        fresh_child_list,
        pending_slots,
        node: source.clone(),
        fields,
        attribute_delegate,
        custom_eq,
        toml_hash: hash.is_some(),
        methods,
        method_kinds,
        method_origins,
        storage_base: base.map(|(id, _)| id),
        fixed_slots: fixed_slots.is_some(),
        slots_only,
        bases,
        concrete_methods,
        abstract_methods,
        allocation_guard,
        abc,
        context_manager,
        mapping,
        dataclass,
        enum_members,
        exception_aliases,
        static_bindings,
        deprecated_forwards,
        generated_initializer,
        initializer,
    })
}

/// Recognize a fixed property declared from locally named accessors.
pub(crate) fn property_accessors<'a>(
    graph: &SourceGraph,
    module: usize,
    value: &'a ast::Expr,
) -> Option<&'a [ast::Expr]> {
    let ast::Expr::Call(call) = value else {
        return None;
    };
    if !graph.reads_builtin(module, &call.func, "property") || !call.arguments.keywords.is_empty() {
        return None;
    }
    let args = call.arguments.args.as_ref();
    ((1..=2).contains(&args.len())
        && args
            .iter()
            .all(|arg| arg.is_name_expr() || arg.is_none_literal_expr()))
    .then_some(args)
}

/// A resolved typing.override marks the same function or descriptor.
/// Reading method metadata still requires explicit native support.
fn method_decorators<'a>(
    graph: &SourceGraph,
    module: usize,
    method: &'a ast::StmtFunctionDef,
) -> &'a [ast::Decorator] {
    if let [marker, tail @ ..] = method.decorator_list.as_slice()
        && graph.resolve(module, &marker.expression)
            == Some(Binding::Intrinsic(Intrinsic::Override))
        && (tail.is_empty()
            || matches!(tail, [d] if
            graph.reads_builtin(module, &d.expression, "staticmethod")
            || graph.reads_builtin(module, &d.expression, "classmethod")))
    {
        return tail;
    }
    &method.decorator_list
}

/// An adjacent final definition overwrites each overload dummy. Never skip
/// a default expression with effects or a decorator with a different origin.
pub(crate) fn overwritten_overload(
    graph: &SourceGraph,
    module: usize,
    rest: &[ast::Stmt],
    in_class: bool,
) -> bool {
    let Some(ast::Stmt::FunctionDef(first)) = rest.first() else {
        return false;
    };
    // An instance call consults the final class dictionary, like a
    // named method. Keep class-construction hooks out of this path.
    if first.name.starts_with("__") && first.name.as_str() != "__call__" {
        return false;
    }
    // Under @overload the descriptor is the argument to the decorator.
    // The implementation must install the same kind of descriptor. Do not
    // infer equivalence for a user wrapper or an intervening class binding.
    let descriptor = |decorators: &[ast::Decorator]| match decorators {
        [] => Some("instance"),
        [d] if graph.reads_builtin(module, &d.expression, "classmethod") => Some("class"),
        [d] if graph.reads_builtin(module, &d.expression, "staticmethod") => Some("static"),
        _ => None,
    };
    let Some((_, suffix)) = first.decorator_list.split_first() else {
        return false;
    };
    let Some(expected) = descriptor(suffix) else {
        return false;
    };
    for (index, statement) in rest.iter().enumerate() {
        let ast::Stmt::FunctionDef(method) = statement else {
            return false;
        };
        if method.name.as_str() != first.name.as_str()
            || method.type_params.is_some()
            || !crate::modules::inert_defaults(&method.parameters)
        {
            return false;
        }
        let decorators = method_decorators(graph, module, method);
        if descriptor(decorators) == Some(expected) {
            return index != 0;
        }
        // abstractmethod marks the same function. Only the preceding
        // overload dummies can disappear. The final definition still goes
        // through normal ABC validation and remains an obligation.
        if in_class
            && index != 0
            && expected == "instance"
            && matches!(decorators, [d] if graph.resolve(module, &d.expression)
                == Some(Binding::Intrinsic(Intrinsic::AbstractMethod)))
            && abstract_declaration(method)
        {
            return true;
        }
        if !matches!(method.decorator_list.as_slice(), [d, suffix @ ..]
            if descriptor(suffix) == Some(expected)
                && graph.resolve(module, &d.expression) == Some(Binding::Intrinsic(Intrinsic::Overload)))
            || !matches!(method.body.as_slice(), [ast::Stmt::Expr(body)]
                if matches!(&*body.value, ast::Expr::EllipsisLiteral(_)))
        {
            return false;
        }
    }
    false
}

/// Resolve declarations whose descriptor cannot bind an instance: a sealed
/// module or an explicit staticmethod over a known function.
fn class_static_binding(
    graph: &SourceGraph,
    module: usize,
    expr: &ast::Expr,
    locals: &HashSet<String>,
) -> Option<Binding> {
    let (value, wrapped) = if let ast::Expr::Call(c) = expr {
        if !graph.reads_builtin(module, &c.func, "staticmethod")
            || locals.contains("staticmethod")
            || !c.arguments.keywords.is_empty()
        {
            return None;
        }
        let [value] = c.arguments.args.as_slice() else {
            return None;
        };
        (value, true)
    } else {
        (expr, false)
    };
    let mut root = value;
    while let ast::Expr::Attribute(a) = root {
        root = &a.value;
    }
    if !matches!(root, ast::Expr::Name(n) if !locals.contains(n.id.as_str())) {
        return None;
    }
    let binding = graph.resolve(module, value)?;
    match (wrapped, binding) {
        (false, Binding::Value(id)) => {
            // A compiled regex is an immutable object in a fixed module binding.
            let stmt = &graph.modules[id.module].parsed.syntax().body[id.statement];
            let init = match stmt {
                ast::Stmt::Assign(a) => Some(a.value.as_ref()),
                ast::Stmt::AnnAssign(a) => a.value.as_deref(),
                _ => None,
            };
            if let Some(ast::Expr::Call(call)) = init
                && graph.resolve(id.module, &call.func)
                    == Some(Binding::Intrinsic(Intrinsic::RegexCompile))
            {
                Some(binding)
            } else {
                None
            }
        }
        (false, Binding::Definition(id))
            if matches!(
                graph.modules[id.module].parsed.syntax().body[id.statement],
                ast::Stmt::ClassDef(_)
            ) =>
        {
            Some(binding)
        }
        (false, Binding::IntrinsicModule(_)) | (true, Binding::Intrinsic(_)) => Some(binding),
        (true, Binding::Definition(id))
            if matches!(
                graph.modules[id.module].parsed.syntax().body[id.statement],
                ast::Stmt::FunctionDef(_)
            ) =>
        {
            Some(binding)
        }
        _ => None,
    }
}

/// A warnings.deprecated wrapper inside a property emits its warning
/// when the accessor is invoked. Only the default category, stack level
/// and a literal message have this lowering. The descriptor itself must
/// still pass the ordinary class-scope checks.
pub(crate) fn property_deprecation<'a>(
    graph: &SourceGraph,
    module: usize,
    method: &'a ast::StmtFunctionDef,
) -> Option<(&'a str, &'a str)> {
    let [outer, marker] = method.decorator_list.as_slice() else {
        return None;
    };
    if method.is_async
        || method.type_params.is_some()
        || method.name.starts_with("__")
        || imre_ast::code_flags::is_generator(&method.body)
    {
        return None;
    }
    match &outer.expression {
        ast::Expr::Name(n) if n.id == "property" => {}
        ast::Expr::Attribute(a)
            if a.attr.as_str() == "setter"
                && a.value
                    .as_name_expr()
                    .is_some_and(|n| n.id == method.name.id) => {}
        _ => return None,
    }
    let factory = marker.expression.as_call_expr()?;
    let [ast::Expr::StringLiteral(message)] = factory.arguments.args.as_ref() else {
        return None;
    };
    let binding = match factory.func.as_ref() {
        ast::Expr::Attribute(attr) => attr.value.as_name_expr()?,
        expr => expr.as_name_expr()?,
    };
    if !factory.arguments.keywords.is_empty()
        || graph.resolve(module, &factory.func)
            != Some(Binding::Intrinsic(Intrinsic::Declaration(
                "warnings.deprecated",
            )))
    {
        return None;
    }
    Some((binding.id.as_str(), message.value.to_str()))
}

/// Only these sealed descriptors affect binding; arbitrary decorators still cannot run.
pub(crate) fn method_kind(
    graph: &SourceGraph,
    module_id: usize,
    method: &ast::StmtFunctionDef,
    class_names: &HashSet<String>,
) -> Result<MethodKind, Report> {
    let module = &graph.modules[module_id];
    let decorators = if let Some((name, _)) = property_deprecation(graph, module_id, method)
        && !class_names.contains(name)
    {
        &method.decorator_list[..1]
    } else {
        method_decorators(graph, module_id, method)
    };
    let [decorator] = decorators else {
        return if decorators.is_empty() {
            Ok(MethodKind::Instance)
        } else {
            Err(module.diagnostic(method, "method decorators cannot be stacked"))
        };
    };
    if graph.resolve(module_id, &decorator.expression)
        == Some(Binding::Intrinsic(Intrinsic::CachedProperty))
        && !method.is_async
    {
        return Ok(MethodKind::Property);
    }
    if graph.resolve(module_id, &decorator.expression)
        == Some(Binding::Intrinsic(Intrinsic::ContextManager))
        && !method.is_async
    {
        return Ok(MethodKind::Instance);
    }
    if let ast::Expr::Name(name) = &decorator.expression
        && graph.reads_builtin(module_id, &decorator.expression, name.id.as_str())
        && !class_names.contains(name.id.as_str())
    {
        match name.id.as_str() {
            "property" => return Ok(MethodKind::Property),
            "classmethod" => return Ok(MethodKind::Class),
            "staticmethod" => return Ok(MethodKind::Static),
            _ => {}
        }
    }
    if let ast::Expr::Attribute(attr) = &decorator.expression
        && attr.attr.as_str() == "setter"
        && let ast::Expr::Name(name) = &*attr.value
        && name.id == method.name.id
        && class_names.contains(name.id.as_str())
    {
        return Ok(MethodKind::PropertySetter);
    }
    Err(module.diagnostic(
        decorator,
        "unsupported method decorator on a fixed-layout class",
    ))
}

pub(crate) fn receiver_field<'a>(expr: &'a ast::Expr, receiver: &str) -> Option<&'a str> {
    let attr = expr.as_attribute_expr()?;
    (attr.value.as_name_expr()?.id == receiver).then(|| attr.attr.as_str())
}

/// Allow annotated locals and direct receiver stores without accepting other lvalues.
pub(crate) fn initializer_assignment<'s>(
    initializer: &ast::StmtFunctionDef,
    statement: &'s ast::Stmt,
) -> Option<(&'s [ast::Expr], &'s ast::Expr)> {
    if let ast::Stmt::AnnAssign(assignment) = statement
        && !(assignment.simple && assignment.target.is_name_expr())
    {
        let receiver = initializer.parameters.iter_non_variadic_params().next()?;
        receiver_field(&assignment.target, receiver.name().as_str())?;
    }
    imre_ast::assignment_parts(statement)
}

struct InitializerFields<'a> {
    fresh_child_list: &'a mut Option<String>,
    owner: DefinitionId,
    constructor_fields: bool,
    exception_layout: bool,
    slotted: bool,
    pending_slots: &'a mut HashSet<String>,
    setters: HashSet<&'a str>,
    declared: &'a [Field],
    exposes_self: bool,
    inherited: &'a [Field],
    bindings: &'a HashMap<String, ClassValue>,
}

/// Checks that a constructor initializes the layout before user code can see it,
/// and reports whether the initialized instance escapes to a callback.
fn check_initializer(
    graph: &SourceGraph,
    initializer: &ast::StmtFunctionDef,
    layout: InitializerFields<'_>,
    hooks: &mut init_hooks::Hooks,
    direct_base: impl Fn(&ast::ExprCall) -> bool,
    lookup: impl Fn(&str, &HashSet<String>) -> Option<Result<Vec<String>, String>>,
    mut record_value_call: impl FnMut(&str, ReadMode, &HashSet<&str>) -> bool,
) -> Result<bool, String> {
    let module = &graph.modules[layout.owner.module];
    let InitializerFields {
        fresh_child_list,
        owner,
        constructor_fields,
        exception_layout,
        slotted,
        pending_slots,
        setters,
        declared: fields,
        exposes_self: base_exposes_self,
        inherited,
        bindings,
    } = layout;
    let receiver = initializer
        .parameters
        .iter_non_variadic_params()
        .next()
        .expect("initializers have a receiver")
        .name()
        .as_str();
    let declared = fields
        .iter()
        .filter(|field| !pending_slots.contains(&field.name))
        .map(|field| field.name.as_str())
        .collect::<HashSet<_>>();
    // Plain class values are available even while the instance is under construction.
    // A write shadows them; it does not initialize a mandatory physical field.
    let mut initialized: HashSet<&str> = bindings
        .iter()
        .filter_map(|(n, v)| matches!(v, ClassValue::Runtime { .. }).then_some(n.as_str()))
        .collect();
    let mut called_super = false;
    let mut called_exception_base = false;
    let mut published = false;
    let touches_layout = |expr: &ast::Expr| {
        // A property setter in the fully initialized tail is an ordinary
        // call, not a physical slot initialization.
        matches!(expr, ast::Expr::Attribute(attr) if attr.attr.as_str() == "__init__"
            || (attr.ctx != ast::ExprContext::Load && !(attr.ctx == ast::ExprContext::Store
                && receiver_field(expr, receiver).is_some_and(|n| setters.contains(n)))))
            || matches!(expr, ast::Expr::Name(name) if name.ctx != ast::ExprContext::Load && name.id == receiver)
    };
    for (index, statement) in initializer.body.iter().enumerate() {
        // Once initialized, no path through the remaining statements is
        // responsible for establishing storage. This includes zero loop iterations.
        // Keep receiver writes and explicit initialization under the layout checks below.
        if !exception_layout
            && (matches!(
                statement,
                ast::Stmt::If(_) | ast::Stmt::Try(_) | ast::Stmt::For(_) | ast::Stmt::While(_)
            ) || matches!(statement, ast::Stmt::Expr(stmt)
                if matches!(&*stmt.value, ast::Expr::Call(call)
                    if receiver_field(&call.func, receiver).is_some()
                        || call.func.as_attribute_expr().is_some_and(|method|
                            receiver_field(&method.value, receiver).is_some_and(|field|
                                initialized.contains(field))))))
            && (inherited.is_empty() || called_super)
            && declared.is_subset(&initialized)
            && !crate::narrowing::assigned_names(&initializer.body[index..]).contains(receiver)
            && !ruff_python_ast::helpers::any_over_body(&initializer.body[index..], touches_layout)
        {
            return Ok(published
                | init_hooks::tail_exposes(
                    &initializer.body[index..],
                    receiver,
                    &initialized,
                    |name| record_value_call(name, ReadMode::Attribute, &initialized),
                ));
        }
        if index + 1 == initializer.body.len()
            && (inherited.is_empty() || called_super)
            && let ast::Stmt::Expr(s) = statement
            && let ast::Expr::Call(call) = &*s.value
            && matches!(&*call.func, ast::Expr::Name(_))
            && matches!(call.arguments.args.first(), Some(ast::Expr::Name(n)) if n.id == receiver)
        {
            // Initialized also contains readable class attributes, which cannot
            // stand in for a missing field when Python receives the instance.
            if !declared.is_subset(&initialized) {
                return Err(module.error(
                    statement,
                    "initialize all instance fields before passing self to a callback",
                ));
            }
            // The bundled method-name check reads the record's layout tag.
            // It neither publishes the receiver nor reads a subclass field.
            let metadata_only = module.is_bundled("unittest")
                && matches!(&*call.func, ast::Expr::Name(name) if name.id == "_validateCaseMethod");
            return Ok(published || !metadata_only);
        }
        if exception_layout
            && let ast::Stmt::Expr(stmt) = statement
            && let ast::Expr::Call(call) = &*stmt.value
            && let Some((_, actual, args)) = explicit_message_initializer(module, call)
            && actual == receiver
        {
            let mut use_self = SelfUse(receiver, None, &initialized);
            for arg in args {
                use_self.visit_expr(arg);
            }
            if let Some(expr) = use_self.1 {
                return Err(module.error(
                    expr,
                    "the incomplete instance cannot escape during construction",
                ));
            }
            // Calling BaseException directly bypasses any user base initializer.
            // Its ordinary fields still have to be initialized by this method.
            called_exception_base = true;
            continue;
        }
        if let Some(name) = init_hooks::called_method(statement, receiver)
            && name != "__init__"
        {
            // Only proven physical fields may be read by a helper or
            // by a later override. A shadowable class value is not a
            // guarantee about the concrete receiver's initialized layout.
            let before = initialized
                .intersection(&declared)
                .copied()
                .map(str::to_owned)
                .collect();
            if let Some(writes) = lookup(name, &before) {
                let writes = writes?;
                for field in &writes {
                    // The checked hook may also create an ordinary instance shadow.
                    // That write does not satisfy any of the required physical fields.
                    if matches!(bindings.get(field), Some(ClassValue::Runtime { .. })) {
                        continue;
                    }
                    let Some(&declared_field) = declared.get(field.as_str()) else {
                        return Err(
                            module.error(statement, "initializer hook writes an undeclared field")
                        );
                    };
                    if !initialized.insert(declared_field) {
                        return Err(module.error(
                            statement,
                            "initializer hook writes an already initialized field",
                        ));
                    }
                }
                hooks.insert(
                    name.to_owned(),
                    init_hooks::Hook {
                        initialized: before,
                        writes,
                    },
                );
                continue;
            }
        }
        if module
            .static_import_target(statement)
            .is_some_and(|name| name != receiver)
        {
            continue;
        }
        let (written_targets, value) = match statement {
            // With a plain receiver, a bare attribute annotation evaluates
            // only the receiver. It neither reads nor initializes the field.
            ast::Stmt::AnnAssign(a)
                if constructor_fields
                    && !exception_layout
                    && a.value.is_none()
                    && receiver_field(&a.target, receiver).is_some() =>
            {
                continue;
            }
            ast::Stmt::If(branch) if !exception_layout => {
                if called_super && initialized_base_update(branch, receiver, inherited) {
                    let mut use_self = SelfUse(receiver, None, &initialized);
                    use_self.visit_stmt(statement);
                    if use_self.1.is_none() {
                        continue;
                    }
                }
                initialized = initializer_paths(module, statement, receiver, &declared, &initialized, inherited.is_empty() || called_super, &mut record_value_call)
                    .ok_or_else(|| module.error(
                        branch,
                        "initializer branches must initialize the same fields without exposing self or reading an uninitialized field",
                    ))?;
                continue;
            }
            ast::Stmt::Try(_) if !exception_layout => {
                initialized = initializer_paths(module, statement, receiver, &declared, &initialized, inherited.is_empty() || called_super, &mut record_value_call)
                    .ok_or_else(|| module.error(statement, "initializer try handlers must abort without exposing self or relying on interrupted field writes"))?;
                continue;
            }
            ast::Stmt::If(branch)
                if exception_layout
                    && initializer.name.as_str() == "__init__"
                    && exceptions::local_choice(initializer, branch) =>
            {
                // Both paths leave the same receiver and initialized fields.
                continue;
            }
            _ if (constructor_fields || statement.is_assign_stmt())
                && let Some(parts) = initializer_assignment(initializer, statement) =>
            {
                parts
            }
            ast::Stmt::Expr(value)
                if value.value.is_string_literal_expr()
                    || value.value.is_ellipsis_literal_expr() =>
            {
                continue;
            }
            ast::Stmt::Expr(value)
                if let ast::Expr::Call(call) = &*value.value
                    && (super_init(call) || direct_base(call)) =>
            {
                if called_super
                    || inherited
                        .iter()
                        .any(|f| initialized.contains(f.name.as_str()))
                {
                    return Err(
                        module.error(call, "base initializer fields may only be initialized once")
                    );
                }
                if base_exposes_self
                    && fields
                        .iter()
                        .skip(inherited.len())
                        .any(|f| !initialized.contains(f.name.as_str()))
                {
                    return Err(module.error(call, "initialize subclass fields before calling a base initializer that exposes self"));
                }
                for argument in call
                    .arguments
                    .args
                    .iter()
                    .skip(usize::from(!super_init(call)))
                    .chain(call.arguments.keywords.iter().map(|kw| &kw.value))
                {
                    let mut use_self = SelfUse(receiver, None, &initialized);
                    use_self.visit_expr(argument);
                    if let Some(expr) = use_self.1 {
                        return Err(module.error(
                            expr,
                            "the incomplete instance cannot escape during construction",
                        ));
                    }
                }
                initialized.extend(inherited.iter().map(|f| f.name.as_str()));
                called_super = true;
                continue;
            }
            ast::Stmt::Assert(assertion) => {
                let mut use_self = SelfUse(receiver, None, &initialized);
                use_self.visit_expr(&assertion.test);
                if let Some(message) = &assertion.msg {
                    use_self.visit_expr(message);
                }
                if let Some(expr) = use_self.1 {
                    return Err(
                        module.error(expr, "an assertion cannot expose an incomplete instance")
                    );
                }
                continue;
            }
            ast::Stmt::Pass(_) => continue,
            ast::Stmt::For(_) | ast::Stmt::While(_) => {
                // The loop may populate existing containers before more
                // fields are initialized. It establishes no new slots, even
                // when the iterable happens to be nonempty.
                if !exception_layout
                    && initializer_loop(statement, receiver, &initialized, |field| {
                        declared.contains(field)
                            && !setters.contains(field)
                            && !bindings.contains_key(field)
                    })
                {
                    continue;
                }
                if slotted
                    && !exception_layout
                    && (inherited.is_empty() || called_super)
                    && init_hooks::publishes_to_children(statement, receiver, &initialized)
                {
                    // A previous iteration may already have published self
                    // if a later assertion raises. No iteration initializes a
                    // receiver slot. Verify all remaining stores as usual.
                    pending_slots
                        .extend(declared.difference(&initialized).map(|n| (*n).to_owned()));
                    published = true;
                    continue;
                }
                return Err(module.error(statement, "initializer loops cannot expose self, rebind the receiver, initialize slots, or read uninitialized fields"));
            }
            _ => {
                return Err(module.error(
                    statement,
                    "__init__ must contain only straight-line local and self.field assignments, assertions, docstrings, or pass",
                ));
            }
        };
        let mut self_use = SelfUse(receiver, None, &initialized);
        self_use.visit_expr(value);
        if let Some(expression) = self_use.1 {
            if let Some(name) = init_hooks::receiver_call(value, receiver, true)
                // Value hooks must be independent of the receiver at every call.
                && matches!(lookup(name, &HashSet::new()), Some(Ok(writes)) if writes.is_empty())
            {
                hooks.entry(name.to_owned()).or_default();
            } else if !exception_layout
                && !published
                && !base_exposes_self
                && let Some(call) = value.as_call_expr()
                && call.arguments.is_empty()
                && let Some(name) = receiver_field(&call.func, receiver)
                && record_value_call(name, ReadMode::CallGraph, &initialized)
            {
                // This proof permits the call. Only the caller's own
                // assignment below establishes the target fields.
            } else if !exception_layout
                && !base_exposes_self
                && !published
                && (inherited.is_empty() || called_super)
                && let [target] = written_targets
                && let Some(field) = receiver_field(target, receiver)
                && declared.contains(field)
                && !initialized.contains(field)
                && !setters.contains(field)
                && declared.difference(&initialized).all(|name| *name == field)
                && init_children::stores_backrefs(graph, owner, initializer, receiver, value)
            {
                // After this assignment child methods can reach the owner.
                // A derived layout must be complete before entering this base.
                *fresh_child_list = Some(field.to_owned());
                published = true;
            } else if exception_layout
                || !(init_hooks::value_call(value, receiver, initializer, &initialized, &declared)
                    .is_some_and(|(name, n)| {
                        record_value_call(name, ReadMode::Instance(n), &initialized)
                    })
                    || init_hooks::factory_call(
                        value,
                        receiver,
                        &initialized,
                        &mut record_value_call,
                    ))
            {
                return Err(module.error(
                    expression,
                    "__init__ cannot expose self before construction or read an uninitialized field",
                ));
            }
        }
        let mut targets = Vec::new();
        for target in written_targets {
            initializer_targets(target, &mut targets);
        }
        for target in targets {
            if let ast::Expr::Name(name) = target {
                if name.id == receiver {
                    return Err(module.error(target, "an initializer cannot rebind its receiver"));
                }
                continue;
            }
            if let ast::Expr::Subscript(item) = target
                && let ast::Expr::Attribute(field) = &*item.value
                && matches!(&*field.value, ast::Expr::Name(name) if name.id == receiver)
                && declared.contains(field.attr.as_str())
            {
                // Storing an item reads the container and its index. It initializes no field.
                let mut use_self = SelfUse(receiver, None, &initialized);
                use_self.visit_expr(target);
                if let Some(expr) = use_self.1 {
                    return Err(module.error(
                        expr,
                        "a subscript assignment cannot expose self or read an uninitialized field",
                    ));
                }
                continue;
            }
            let ast::Expr::Attribute(attribute) = target else {
                return Err(module.error(target, "__init__ must assign a declared self.field"));
            };
            if !matches!(&*attribute.value, ast::Expr::Name(name) if name.id == receiver) {
                return Err(module.error(target, "__init__ must assign a declared self.field"));
            }
            let name = attribute.attr.as_str();
            if matches!(bindings.get(name), Some(ClassValue::Runtime { .. })) {
                continue;
            }
            if !declared.contains(name) {
                return Err(module.error(
                    target,
                    &format!("field {name:?} is not declared in the class"),
                ));
            }
            // A completed base initializer owns these fields. A subclass assignment
            // replaces their values through the same field store as an ordinary method.
            if !initialized.insert(name)
                && !(called_super && inherited.iter().any(|field| field.name == name))
            {
                return Err(module.error(
                    target,
                    &format!("field {name:?} is initialized more than once"),
                ));
            }
        }
    }
    if !inherited.is_empty() && !called_super && !called_exception_base {
        return Err(module.error(initializer, "an explicit subclass initializer must call super().__init__ to initialize inherited fields"));
    }
    let missing = fields
        .iter()
        .filter(|field| {
            declared.contains(field.name.as_str()) && !initialized.contains(field.name.as_str())
        })
        .map(|field| field.name.as_str())
        .collect::<Vec<_>>();
    if !missing.is_empty() {
        return Err(module.error(
            initializer,
            &format!(
                "__init__ does not initialize fields: {}",
                missing.join(", ")
            ),
        ));
    }
    Ok(published)
}

/// A single literal update to an existing base slot does not change
/// which fields are ready when control rejoins the constructor.
fn initialized_base_update(branch: &ast::StmtIf, receiver: &str, inherited: &[Field]) -> bool {
    let [ast::Stmt::Assign(store)] = branch.body.as_slice() else {
        return false;
    };
    let [target] = store.targets.as_slice() else {
        return false;
    };
    branch.elif_else_clauses.is_empty()
        && store.value.is_literal_expr()
        && receiver_field(target, receiver).is_some_and(|n| inherited.iter().any(|f| f.name == n))
        && !ast::helpers::any_over_expr(&branch.test, |e| match e {
            ast::Expr::Name(n) => {
                n.ctx != ast::ExprContext::Load
                    || matches!(
                        n.id.as_str(),
                        "locals" | "vars" | "super" | "__class__" | "eval" | "exec"
                    )
            }
            ast::Expr::Call(_) | ast::Expr::Lambda(_) | ast::Expr::Named(_) => true,
            _ => false,
        })
}

/// An augmented assignment reads its receiver slot before updating it. It
/// can never establish a missing slot, even if the loop runs at least once.
fn initializer_loop(
    statement: &ast::Stmt,
    receiver: &str,
    ready: &HashSet<&str>,
    writable: impl Fn(&str) -> bool,
) -> bool {
    fn supported(stmt: &ast::Stmt, updates: &mut HashSet<TextRange>) -> bool {
        let mut suite = |body: &[ast::Stmt]| body.iter().all(|s| supported(s, updates));
        match stmt {
            ast::Stmt::For(s) => !s.is_async && suite(&s.body) && suite(&s.orelse),
            ast::Stmt::While(s) => suite(&s.body) && suite(&s.orelse),
            ast::Stmt::If(s) => {
                suite(&s.body) && s.elif_else_clauses.iter().all(|arm| suite(&arm.body))
            }
            ast::Stmt::AugAssign(update) => {
                updates.insert(update.target.range());
                true
            }
            ast::Stmt::Assign(_)
            | ast::Stmt::Expr(_)
            | ast::Stmt::Raise(_)
            | ast::Stmt::Break(_)
            | ast::Stmt::Continue(_)
            | ast::Stmt::Pass(_) => true,
            _ => false,
        }
    }
    let mut updates = HashSet::new();
    if !supported(statement, &mut updates)
        || ast::helpers::any_over_body(std::slice::from_ref(statement), |expr| match expr {
            ast::Expr::Name(n) => {
                (n.ctx != ast::ExprContext::Load && n.id == receiver)
                    || matches!(
                        n.id.as_str(),
                        "super" | "__class__" | "vars" | "locals" | "eval" | "exec"
                    )
            }
            ast::Expr::Attribute(a) => {
                a.attr.as_str() == "__init__"
                    || (a.ctx != ast::ExprContext::Load
                        && !(updates.contains(&a.range())
                            && receiver_field(expr, receiver)
                                .is_some_and(|field| ready.contains(field) && writable(field))))
            }
            ast::Expr::Lambda(_) | ast::Expr::Yield(_) | ast::Expr::YieldFrom(_) => true,
            _ => false,
        })
    {
        return false;
    }
    let mut use_self = SelfUse(receiver, None, ready);
    use_self.visit_stmt(statement);
    use_self.1.is_none()
}

/// Check each arm with its own set of initialized fields. A subsequent
/// statement must see the same layout on every normally returning path.
/// Keep the original branch for expression evaluation, typing and lowering.
fn initializer_paths<'a>(
    module: &SourceModule,
    statement: &ast::Stmt,
    receiver: &str,
    declared: &HashSet<&'a str>,
    before: &HashSet<&'a str>,
    can_return: bool,
    record_value_call: &mut impl FnMut(&str, ReadMode, &HashSet<&str>) -> bool,
) -> Option<HashSet<&'a str>> {
    // Only the leftmost iterator of a generator is evaluated here.
    // Its deferred body cannot capture the partially initialized receiver.
    let safe = |expr: &ast::Expr| {
        struct Check<'a> {
            receiver: &'a str,
            valid: bool,
        }
        impl<'ast> Visitor<'ast> for Check<'_> {
            fn visit_expr(&mut self, e: &'ast ast::Expr) {
                use imre_ast::comprehension::Output;
                if !self.valid {
                    return;
                }
                if let Some((output, clauses)) = Output::from_expr(e) {
                    let [clause] = clauses else {
                        self.valid = false;
                        return;
                    };
                    if clause.is_async
                        || !matches!(&clause.target, ast::Expr::Name(n) if n.id.as_str() != self.receiver)
                    {
                        self.valid = false;
                        return;
                    }
                    self.visit_expr(&clause.iter);
                    for value in clause.ifs.iter().chain(output.elements()) {
                        if matches!(output, Output::Generator(_))
                            && ast::helpers::any_over_expr(
                                value,
                                |part| matches!(part, ast::Expr::Name(n) if n.id.as_str() == self.receiver),
                            )
                        {
                            self.valid = false;
                            return;
                        }
                        self.visit_expr(value);
                    }
                    return;
                }
                match e {
                    ast::Expr::Name(n) => {
                        self.valid = n.ctx == ast::ExprContext::Load
                            && !matches!(
                                n.id.as_str(),
                                "super" | "__class__" | "vars" | "locals" | "eval" | "exec"
                            );
                    }
                    ast::Expr::Attribute(a) if a.attr.as_str() == "__init__" => self.valid = false,
                    ast::Expr::Lambda(_)
                    | ast::Expr::Named(_)
                    | ast::Expr::DictComp(_)
                    | ast::Expr::Yield(_)
                    | ast::Expr::YieldFrom(_) => self.valid = false,
                    _ => walk_expr(self, e),
                }
            }
        }
        let mut check = Check {
            receiver,
            valid: true,
        };
        check.visit_expr(expr);
        check.valid
    };
    let readable = |expr: &ast::Expr, ready: &HashSet<&str>| {
        let mut use_self = SelfUse(receiver, None, ready);
        use_self.visit_expr(expr);
        use_self.1.is_none()
    };
    // An exception may interrupt *any* store. Only the input state
    // is available to a handler. If every handler raises, the protected
    // suite is the only path to the following statement.
    fn aborts(body: &[ast::Stmt], valid: &impl Fn(&ast::Expr) -> bool) -> bool {
        let Some((ast::Stmt::Raise(last), prefix)) = body.split_last() else {
            return false;
        };
        prefix.iter().all(|stmt| {
            matches!(stmt, ast::Stmt::If(test)
                if test.elif_else_clauses.is_empty() && valid(&test.test)
                && aborts(&test.body, valid))
        }) && last.exc.as_deref().is_none_or(valid)
            && last.cause.as_deref().is_none_or(valid)
    }
    let mut arms = Vec::new();
    let exhaustive = match statement {
        ast::Stmt::If(branch) => {
            arms.push((Some(&*branch.test), &branch.body));
            arms.extend(
                branch
                    .elif_else_clauses
                    .iter()
                    .map(|c| (c.test.as_ref(), &c.body)),
            );
            branch
                .elif_else_clauses
                .last()
                .is_some_and(|c| c.test.is_none())
        }
        ast::Stmt::Try(block)
            if !block.is_star
                && block.orelse.is_empty()
                && block.finalbody.is_empty()
                && !block.handlers.is_empty() =>
        {
            let valid = |expr: &ast::Expr| safe(expr) && readable(expr, before);
            for handler in &block.handlers {
                let ast::ExceptHandler::ExceptHandler(handler) = handler;
                if handler
                    .name
                    .as_ref()
                    .is_some_and(|name| name.as_str() == receiver)
                    || !handler.type_.as_deref().is_none_or(valid)
                    || !aborts(&handler.body, &valid)
                {
                    return None;
                }
            }
            arms.push((None, &block.body));
            true
        }
        _ => return None,
    };
    let mut joined = (!exhaustive).then(|| before.clone());
    'arms: for (test, body) in arms {
        if test.is_some_and(|test| !safe(test) || !readable(test, before)) {
            return None;
        }
        let mut ready = before.clone();
        let mut written = HashSet::new();
        for stmt in body {
            match stmt {
                _ if let Some((stores, value)) = imre_ast::assignment_parts(stmt)
                    && safe(value)
                    && (readable(value, &ready)
                        || init_hooks::factory_call(
                            value,
                            receiver,
                            &ready,
                            record_value_call,
                        )) =>
                {
                    // The right side sees the old state. Only a successful
                    // unpack reaches the next statement with all targets set.
                    let mut targets = Vec::new();
                    for target in stores {
                        initializer_targets(target, &mut targets);
                    }
                    for target in targets {
                        if let ast::Expr::Name(n) = target
                            && n.id.as_str() != receiver
                        {
                            continue;
                        }
                        let name = receiver_field(target, receiver)?;
                        // A conditional override of an existing default
                        // does not establish a new slot on just one path.
                        let field = *declared.get(name)?;
                        if !written.insert(field) {
                            return None;
                        }
                        ready.insert(field);
                    }
                }
                ast::Stmt::Assert(assertion)
                    if safe(&assertion.test)
                        && readable(&assertion.test, &ready)
                        && assertion
                            .msg
                            .as_deref()
                            .is_none_or(|msg| safe(msg) && readable(msg, &ready)) => {}
                ast::Stmt::Expr(expr)
                    if matches!(&*expr.value, ast::Expr::Call(_))
                        && safe(&expr.value)
                        && readable(&expr.value, &ready) => {}
                ast::Stmt::Return(exit)
                    if exit.value.is_none() && can_return && declared.is_subset(&ready) =>
                {
                    // This path constructs a complete instance. Its fields
                    // are not available on the fallthrough path.
                    continue 'arms;
                }
                ast::Stmt::If(_) | ast::Stmt::Try(_) => {
                    ready = initializer_paths(
                        module,
                        stmt,
                        receiver,
                        declared,
                        &ready,
                        can_return,
                        record_value_call,
                    )?;
                }
                _ if module
                    .static_import_target(stmt)
                    .is_some_and(|name| name != receiver) => {}
                ast::Stmt::Raise(r)
                    if r.cause.is_none()
                        && r.exc
                            .as_deref()
                            .is_some_and(|e| safe(e) && readable(e, &ready)) =>
                {
                    continue 'arms;
                }
                ast::Stmt::Pass(_) => {}
                _ => return None,
            }
        }
        if joined.as_ref().is_some_and(|other| other != &ready) {
            return None;
        }
        joined = Some(ready);
    }
    Some(joined.unwrap_or_else(|| before.clone()))
}

/// Chained and nested assignments must still initialize only declared fields.
/// A starred target receives one list, so it has the same field requirement.
fn initializer_targets<'a>(target: &'a ast::Expr, targets: &mut Vec<&'a ast::Expr>) {
    match target {
        ast::Expr::Tuple(tuple) => {
            for target in &tuple.elts {
                initializer_targets(target, targets);
            }
        }
        ast::Expr::List(list) => {
            for target in &list.elts {
                initializer_targets(target, targets);
            }
        }
        ast::Expr::Starred(starred) => initializer_targets(&starred.value, targets),
        _ => targets.push(target),
    }
}

struct SelfUse<'a, 'b>(&'a str, Option<&'a ast::Expr>, &'b HashSet<&'a str>);

impl<'a> Visitor<'a> for SelfUse<'a, '_> {
    fn visit_expr(&mut self, expression: &'a ast::Expr) {
        if self.1.is_some() {
            return;
        }
        if let ast::Expr::Attribute(field) = expression
            && matches!(&*field.value, ast::Expr::Name(name) if name.id == self.0)
            && self.2.contains(field.attr.as_str())
        {
            return;
        }
        if let ast::Expr::Lambda(lambda) = expression
            && lambda.parameters.as_ref().is_some_and(|parameters| {
                parameters
                    .iter_non_variadic_params()
                    .any(|parameter| parameter.name().as_str() == self.0)
            })
        {
            // Defaults are rejected, and this self belongs only to the lambda.
            return;
        }
        // A comprehension target named self is distinct from the incomplete
        // receiver. Its leftmost iterable still belongs to the enclosing scope.
        if let Some(plan) = imre_ast::comprehension::Plan::from_expr(expression)
            && plan.binds_name(self.0)
        {
            self.visit_expr(plan.outer);
            return;
        }
        // Zero-argument super can pass the receiver to a base method implicitly.
        if matches!(expression, ast::Expr::Name(name) if name.id == self.0)
            || matches!(expression, ast::Expr::Call(call)
                if call.arguments.args.is_empty() && call.arguments.keywords.is_empty()
                    && call.func.as_name_expr().is_some_and(|name| name.id == "super"))
        {
            self.1 = Some(expression);
        } else {
            walk_expr(self, expression);
        }
    }
}

#[cfg(test)]
mod fixed_slot_tests {
    use super::*;

    #[test]
    fn creating_a_bound_method_in_a_hook_does_not_authorize_calls_or_leaks() {
        // Keep a real field pending until the end of the hook. An ordinary
        // call on an already complete receiver is checked with its body,
        // not during collection of the constructor's required write set.
        for body in [
            "self.alias = self.show\n        later = self.alias()",
            "v = self.show\n        later = v()\n        self.alias = self.show",
            "v = self.show\n        leaked = publish(v)\n        self.alias = self.show",
            "self.alias = self.show\n        more = self",
            "self.alias = self.show\n        later = self.missing",
            "self.alias = self.show\n        self.alias = self.show",
        ] {
            let source = format!(
                "class Reader:\n    def __init__(self) -> None:\n        self.ready: int\n        self.configure()\n    def show(self) -> int:\n        return 1\n    def configure(self) -> None:\n        {body}\n        self.ready = 1\n"
            );
            let graph = SourceGraph::single(&source).unwrap();
            assert!(Classes::collect(&graph).is_err(), "accepted {body}");
        }
    }

    #[test]
    fn a_saved_method_in_a_hook_has_a_distinct_slot() {
        let graph = SourceGraph::single(
            "class Reader:\n    def __init__(self) -> None:\n        self.configure()\n    def show(self) -> int:\n        return 1\n    def configure(self) -> None:\n        self.alias = self.show\n",
        ).unwrap();
        let classes = Classes::collect(&graph).unwrap();
        let class = &classes.definitions[0];
        assert_eq!(class.callback_fields, HashSet::from(["alias".to_owned()]));
        assert_eq!(class.fields.len(), 1);
        assert_eq!(class.fields[0].name, "alias");
    }

    #[test]
    fn population_loops_cannot_initialize_slots_or_rebind_the_receiver() {
        for body in [
            "for self in range(n): print(n)",
            "for self.values in range(n): print(n)",
            "for i in range(n): self.values = [i]",
            "for i in range(n): self.size += i",
            "for i in range(n): self.values += self",
            "for i in range(n): self.values += self.missing",
            "for i in range(n): other.values += i",
            "for i in range(n): print([i for self.values in range(i)])",
            "for i in range(n): print([i for self in range(i)])",
            "while n: self = n",
            "while n:\n            try: print(n)\n            except ValueError as self: pass",
            "for i in range(n): self.__init__(i)",
            "for i in range(n): self.values.append(self.size)\n        self.size = n",
            "for i in range(n): print(self)\n        self.size = n",
            "for i in range(n): return\n        self.size = n",
        ] {
            let source = format!(
                "class Buffer:\n    def __init__(self, n: int):\n        self.values = [0]\n        {body}\n"
            );
            let graph = SourceGraph::single(&source).unwrap();
            let Err(error) = Classes::collect(&graph) else {
                panic!("accepted {body}");
            };
            assert!(error.to_string().contains("initializer loops"), "{error}");
        }
    }

    #[test]
    fn a_base_loop_cannot_publish_an_incomplete_subclass() {
        let source = r#"class Base:
    def __init__(self):
        for i in range(1): print(self)
class Child(Base):
    def __init__(self):
        super().__init__()
        self.x = 1
"#;
        let graph = SourceGraph::single(source).unwrap();
        let Err(error) = Classes::collect(&graph) else {
            panic!("base published a partially initialized subclass");
        };
        assert!(
            error
                .to_string()
                .contains("initialize subclass fields before"),
            "{error}"
        );
    }

    #[test]
    fn literal_slots_retain_tuple_and_exact_fixed_fields() {
        let source = r#"class Coordinate(object):
    __slots__ = ("x", "y")
    x: float
    y: float
    def __init__(self, x: float, y: float):
        self.x = x
        self.y = y
print(Coordinate(1.0, 2.0).x)
"#;
        let graph = SourceGraph::single(source).unwrap();
        let classes = Classes::collect(&graph).unwrap();
        let class = &classes.definitions[0];
        assert_eq!(
            class
                .fields
                .iter()
                .map(|field| field.name.as_str())
                .collect::<Vec<_>>(),
            ["x", "y"]
        );
        assert_eq!(
            literal_fixed_slots(&class.static_bindings["__slots__"]),
            Some(["x".to_owned(), "y".to_owned()].as_slice())
        );
        let llvm = crate::compile(source, &crate::CompileOptions::default()).unwrap();
        assert!(!llvm.lines().any(|line| line.contains("call ")
            && (line.contains("@imre_dyn_") || line.contains("@imre_boxed_"))));
    }

    #[test]
    fn partial_conflicting_private_and_inherited_slots_stay_closed() {
        for source in [
            "class C:\n    __slots__ = ('x', 'y')\n    x: int\n    def __init__(self, x: int): self.x = x\n",
            "class C:\n    __slots__ = ('x',)\n    x = 1\n",
            "class C:\n    __slots__ = ('__weakref__',)\n",
            "class C:\n    __slots__ = ('x', 'x')\n",
            "class C:\n    __slots__ = ('x',)\n    x: int\n    def __init__(self, x: int): self.x = x\nclass D(C): pass\n",
        ] {
            let graph = SourceGraph::single(source).unwrap();
            assert!(Classes::collect(&graph).is_err(), "{source}");
        }
    }
}
