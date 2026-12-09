//! Collects fixed class shapes before nominal type resolution and executable lowering.

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use ruff_db::parsed::ParsedModuleRef;
use ruff_python_ast as ast;
use ruff_python_ast::visitor::{Visitor, walk_expr};
use ty_python_core::ast_node_ref::AstNodeRef;

use crate::frontend::phase::{Diagnostic, Kind};
use crate::ir::Type;
use crate::modules::{
    Binding, DefinitionId, Intrinsic, IntrinsicModule, SourceGraph, SourceModule,
};

mod constants;
mod dataclasses;
mod enums;
mod exception_forwarders;
mod exceptions;
mod inheritance;
mod init_hooks;
mod init_mappings;
mod multiple_bases;
mod record_hash;
pub(crate) use constants::ClassValue;
pub(crate) use dataclasses::{ContainerFactory, DataclassOptions, FieldDefault};
pub(crate) use exception_forwarders::{ForwardingInitializer, mangle_fields, private_field};
pub(crate) use exceptions::explicit_message_initializer;
pub(crate) use inheritance::{direct_base_init, super_init, super_method};
pub(crate) use multiple_bases::{
    BaseMethod, base_initializer, is_base_initializer, runs_as_base, super_copy, super_target,
};

pub(crate) const EXCEPTION_ARGS_SLOT: &str = "<exception arguments>";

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
    pub(crate) exceptions: HashMap<DefinitionId, u32>,
    pub(crate) registered_classes: HashSet<DefinitionId>,
    pub(crate) scoped_bases: HashMap<DefinitionId, (&'syntax ast::Expr, &'static str)>,
    pub(crate) exception_declarations: Vec<crate::types::NamedException>,
    pub(crate) ids: HashMap<DefinitionId, usize>,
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

pub(crate) struct Class<'syntax> {
    pub(crate) skip_decorators: Vec<SkipDecorator>,
    pub(crate) definition: DefinitionId,
    pub(crate) name: String,
    pub(crate) node: Cow<'syntax, ast::StmtClassDef>,
    pub(crate) fields: Vec<Field>,
    pub(crate) methods: Vec<ClassMethod>,
    /// Field writes required of every override called during construction.
    pub(crate) init_hooks: init_hooks::Hooks,
    /// A base initializer that passes self to Python needs the entire derived layout ready.
    pub(crate) init_exposes_self: bool,
    pub(crate) method_kinds: Vec<MethodKind>,
    /// Declaring class for the corresponding method's imports and lexical super.
    pub(crate) method_origins: Vec<DefinitionId>,
    /// The parent whose field layout and initializer the receiver inherits.
    pub(crate) storage_base: Option<usize>,
    /// Ancestors in Python method lookup order.
    pub(crate) bases: Vec<usize>,
    /// This class or one it extends lists several bases beyond a storage base and
    /// one mixin, so `super()` follows `bases` from the calling method's class.
    pub(crate) combined: bool,
    pub(crate) abstract_methods: HashSet<String>,
    pub(crate) abc: bool,
    /// This layout inherits the collections.abc.Mapping primitives and mixins.
    pub(crate) mapping: bool,
    pub(crate) toml_hash: bool,
    pub(crate) dataclass: Option<DataclassOptions>,
    pub(crate) enum_members: Option<enums::Members>,
    pub(crate) exception_aliases: HashMap<String, ExceptionAlias>,
    pub(crate) forwarder: Option<ForwardingInitializer>,
    pub(crate) static_bindings: HashMap<String, ClassValue>,
    /// This class and every class it extends declare `__slots__`: an instance has
    /// no `__dict__`, so it takes no attribute beyond the slots.
    pub(crate) slotted: bool,
    pub(crate) generated_initializer: bool,
    /// Index into `methods`, including the initializer itself.
    pub(crate) initializer: Option<usize>,
}

impl Class<'_> {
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
pub(crate) struct Field {
    pub(crate) module: usize,
    pub(crate) name: String,
    pub(crate) annotation: ast::Expr,
    pub(crate) weak_proxy: bool,
    pub(crate) default: Option<FieldDefault>,
    pub(crate) kw_only: bool,
    pub(crate) repr: bool,
    pub(crate) compare: bool,
}

const PRESENCE: &str = "<bound ";

/// The hidden field that records whether `name` has been assigned. A class has
/// one for each field its `__init__` is not proved to set before the instance
/// can be seen; allocation leaves it zero and every store to the field sets it.
pub(crate) fn presence_field(name: &str) -> String {
    format!("{PRESENCE}{name}>")
}

pub(crate) fn is_presence_field(name: &str) -> bool {
    name.starts_with(PRESENCE)
}

fn private_name(name: &str) -> bool {
    name.starts_with("__") && !name.ends_with("__")
}

/// A private name this class body uses that a base already holds as a field,
/// method or class value. Python mangles each by its own class; layouts do not.
fn shared_private_name(
    node: &ast::StmtClassDef,
    parents: [Option<(usize, &Class)>; 2],
) -> Option<String> {
    let inherited = parents
        .iter()
        .flatten()
        .flat_map(|(_, parent)| {
            parent
                .fields
                .iter()
                .map(|field| field.name.as_str())
                .chain(parent.methods.iter().map(|method| method.name.as_str()))
                .chain(parent.static_bindings.keys().map(String::as_str))
        })
        .filter(|name| private_name(name))
        .collect::<HashSet<_>>();
    if inherited.is_empty() {
        return None;
    }
    let own = node.body.iter().find_map(|statement| {
        let name = match statement {
            ast::Stmt::FunctionDef(function) => function.name.as_str(),
            ast::Stmt::Assign(assign) => assign.targets.first()?.as_name_expr()?.id.as_str(),
            ast::Stmt::AnnAssign(assign) => assign.target.as_name_expr()?.id.as_str(),
            _ => return None,
        };
        inherited.get(name).copied()
    });
    if let Some(name) = own {
        return Some(name.to_owned());
    }
    let mut used = None;
    ruff_python_ast::helpers::any_over_body(&node.body, |expression| {
        if let Some(attribute) = expression.as_attribute_expr()
            && inherited.contains(attribute.attr.as_str())
        {
            used = Some(attribute.attr.to_string());
        }
        used.is_some()
    });
    used
}

fn context_method(name: &str) -> bool {
    matches!(name, "__enter__" | "__exit__")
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
    slot_names(values).then_some(values)
}

fn slot_names(values: &[String]) -> bool {
    let mut seen = HashSet::new();
    !values.is_empty()
        && values.iter().all(|name| {
            let mut bytes = name.bytes();
            !name.starts_with("__")
                && bytes
                    .next()
                    .is_some_and(|c| c.is_ascii_alphabetic() || c == b'_')
                && bytes.all(|c| c.is_ascii_alphanumeric() || c == b'_')
                && seen.insert(name.as_str())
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
        if self.registered_classes.iter().any(|id| id.module == module) {
            return true;
        }
        self.definitions.iter().any(|class| {
            class.definition.module == module && (!class.skip_decorators.is_empty() || class.static_bindings.values().any(|value| {
                matches!(value, ClassValue::Runtime { .. })
                    || matches!(value, ClassValue::Strings { owner, .. } if *owner == class.definition)
            }))
        })
    }

    pub(crate) fn instance(&self, id: usize) -> Type {
        if let Some(members) = &self.definitions[id].enum_members {
            if members.integer || members.http == Some(enums::HttpEnum::Status) {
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

    #[cfg(test)]
    pub(crate) fn collect(graph: &'syntax SourceGraph) -> Result<Self, Diagnostic> {
        Self::collect_layouts(graph, None)
    }

    /// Every layout that can be built, skipping refused classes. For the facts
    /// comparison only; the result is not a program that can be lowered.
    pub(crate) fn survey(graph: &'syntax SourceGraph) -> Result<Self, Diagnostic> {
        Self::assemble(graph, None, true)
    }

    /// Assigns nominal identities in module and source order. A registered binder may
    /// retain completed declarations when a fixed layout reports its first error.
    pub(crate) fn collect_layouts(
        graph: &'syntax SourceGraph,
        first_layout: Option<&mut Option<Diagnostic>>,
    ) -> Result<Self, Diagnostic> {
        Self::assemble(graph, first_layout, false)
    }

    fn assemble(
        graph: &'syntax SourceGraph,
        first_layout: Option<&mut Option<Diagnostic>>,
        survey: bool,
    ) -> Result<Self, Diagnostic> {
        let mut resolved = exceptions::collect(graph)?;
        let mut registered_classes = std::mem::take(&mut resolved.registered);
        let mut source_nodes = Vec::new();
        let mut scoped_bases = HashMap::new();
        let mut ids = HashMap::new();
        for (module_id, module) in graph.modules.iter().enumerate() {
            for (statement, node) in module.parsed.syntax().body.iter().enumerate() {
                if let ast::Stmt::ClassDef(node) = node {
                    let definition = DefinitionId {
                        module: module_id,
                        statement,
                    };
                    if !graph.includes(definition)
                        || (resolved.ids.contains_key(&definition)
                            && !resolved.layouts.contains(&definition))
                    {
                        continue;
                    }
                    // Select the boxed base before inferring fixed layouts for any mixins.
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
                        if graph.entry_profile.requires_fixed_entry() {
                            return Err(module
                                .diagnostic(base, &format!("{name} requires object lowering"))
                                .classified(Kind::ScopedClassLayout));
                        }
                        if module.is_program_source() {
                            scoped_bases.insert(definition, (base, name));
                        }
                        registered_classes.insert(definition);
                    }
                    ids.insert(definition, source_nodes.len());
                    let mut record = Cow::Borrowed(node);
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
                    // An inactive unittest skip returns the original function. Normalize only
                    // calls whose arguments and namespace lookups cannot execute Python code.
                    for (index, statement) in node.body.iter().enumerate() {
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
                    source_nodes.push((definition, record));
                }
            }
        }
        let (definitions, registered_classes) = inheritance::resolve(
            graph,
            &source_nodes,
            &mut ids,
            &resolved,
            registered_classes,
            first_layout,
            survey,
        )?;
        // An inner class uses the object runtime, but every fixed class must validate first.
        if !survey && let Some(error) = graph.class_layout_error.borrow().as_ref() {
            return Err(error.clone());
        }
        let data_names: HashSet<_> = definitions
            .iter()
            .flat_map(|class| {
                class.static_bindings.iter().filter_map(|(name, value)| {
                    matches!(value, ClassValue::Runtime { .. }).then_some(name.as_str())
                })
            })
            .collect();
        let attribute_writes = constants::attribute_writes(graph, &data_names);
        Ok(Self {
            definitions,
            attribute_writes,
            ids,
            exceptions: resolved.ids,
            registered_classes,
            exception_declarations: resolved.named,
            scoped_bases,
        })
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

/// Recognize a factory on an imported source module while the class namespace is still being built.
fn source_method_factory(
    graph: &SourceGraph,
    module: usize,
    decorator: &ast::Decorator,
    class_names: &HashSet<String>,
) -> bool {
    let ast::Expr::Call(call) = &decorator.expression else {
        return false;
    };
    let mut root = call.func.as_ref();
    while let ast::Expr::Attribute(attr) = root {
        root = &attr.value;
    }
    let Some(owner) = root.as_name_expr() else {
        return false;
    };
    let Some(Binding::Definition(id)) = graph.resolve(module, &call.func) else {
        return false;
    };
    let source = &graph.modules[id.module];
    id.module != module
        && !class_names.contains(owner.id.as_str())
        && !source.bundled
        && matches!(
            source.parsed.syntax().body[id.statement],
            ast::Stmt::FunctionDef(_)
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
            if probe
                .func
                .as_name_expr()
                .is_some_and(|name| name.id == "hasattr")
                && graph.resolve(module, &probe.func).is_none()
                && probe.arguments.keywords.is_empty()
                && let [object @ ast::Expr::Name(_), ast::Expr::StringLiteral(name)] =
                    probe.arguments.args.as_ref()
                && graph
                    .session
                    .is_stdlib_function(module, &probe.func, "builtins", "hasattr")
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

pub(crate) fn defines_pickle_reducer(node: &ast::StmtClassDef) -> bool {
    let reducer = |name: &str| matches!(name, "__reduce__" | "__reduce_ex__" | "__getstate__");
    let binding = |target: &ast::Expr| {
        target
            .as_name_expr()
            .is_some_and(|n| reducer(n.id.as_str()))
    };
    node.body.iter().any(|stmt| match stmt {
        ast::Stmt::FunctionDef(f) => reducer(f.name.as_str()),
        ast::Stmt::Assign(a) => a.targets.iter().any(binding),
        ast::Stmt::AnnAssign(a) => a.value.is_some() && binding(&a.target),
        _ => false,
    })
}

// Keep a decorator error local to its class until we know how that class is built.
#[derive(Default)]
struct DeferredMethodDecorators {
    has_runtime_method: bool,
    unsupported: Option<Diagnostic>,
}

fn collect_class<'syntax>(
    graph: &SourceGraph,
    module: &SourceModule,
    definition: DefinitionId,
    source: &Cow<'syntax, ast::StmtClassDef>,
    parents: [Option<(usize, &Class)>; 2],
    declarations: &exceptions::Declarations,
    decorators: &mut DeferredMethodDecorators,
) -> Result<Option<Class<'syntax>>, Diagnostic> {
    let node = source.as_ref();
    let exception_layout = declarations.layouts.contains(&definition);
    let exceptions = &declarations.ids;
    let base = parents[0];
    if let Some(name) = shared_private_name(node, parents) {
        return Err(module.diagnostic(
            node,
            &format!(
                "private name {name:?} is also used by a base class; Python keeps them separate, which needs name mangling"
            ),
        ));
    }
    if defines_pickle_reducer(node) {
        graph.needs_object_runtime.set(true);
        if !graph.entry_profile.requires_fixed_entry() {
            return Ok(None);
        }
        return Err(module.diagnostic(node, "pickle reducers require the object runtime"));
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
        [key]
            if key.arg.as_deref() == Some("metaclass")
                && graph.resolve(definition.module, &key.value)
                    == Some(Binding::Intrinsic(Intrinsic::AbcMeta))
                && graph.session.is_known_class(
                    definition.module,
                    &key.value,
                    ty_python_semantic::types::KnownClass::ABCMeta,
                ) =>
        {
            true
        }
        _ => {
            return Err(module.diagnostic(
                node,
                "class metaclasses and keyword arguments are unsupported",
            ));
        }
    };
    let abc = abc_meta
        || mapping
        || base.is_some_and(|(_, parent)| parent.abc)
        || node.arguments.as_ref().is_some_and(|args| {
            args.args.iter().any(|arg| {
                graph.resolve(definition.module, arg) == Some(Binding::Intrinsic(Intrinsic::Abc))
            })
        });
    if node.type_params.is_some() {
        graph.needs_object_runtime.set(true);
        return Err(module.diagnostic(node, "class type parameters require the object runtime"));
    }
    let mut enum_members = is_enum.then(enums::Members::default);
    if let Some(members) = &mut enum_members {
        members.http = http;
        members.integer = http.is_none()
            && node.arguments.as_ref().is_some_and(|args| {
                graph.resolve(definition.module, &args.args[0])
                    == Some(Binding::Intrinsic(Intrinsic::IntEnum))
            });
        members.plain = node.arguments.as_ref().is_some_and(|args| {
            graph.resolve(definition.module, &args.args[0])
                == Some(Binding::Intrinsic(Intrinsic::StandardEnum))
        });
    }
    let mut skip_decorators = Vec::new();
    for decorator in &node.decorator_list {
        let Some(skip) = unittest_skip_decorator(graph, definition.module, decorator, None)? else {
            skip_decorators.clear();
            break;
        };
        skip_decorators.push(skip);
    }
    // functools.total_ordering returns the class; its orderings are derived at each comparison.
    let total_ordering = matches!(node.decorator_list.as_slice(), [decorator]
        if graph.session.is_stdlib_function(
            definition.module,
            &decorator.expression,
            "functools",
            "total_ordering",
        ));
    let dataclass =
        if http.is_some()
            || !skip_decorators.is_empty()
            || node.decorator_list.is_empty()
            || total_ordering
        {
            None
        } else if let Some(options) = dataclasses::options(graph, definition.module, node)? {
            Some(options)
        } else {
            // An ordinary decorator can publish any value in place of the class.
            return Ok(None);
        };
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
        .then(|| ForwardingInitializer::collect(definition, node, base.map(|(_, c)| c), module))
        .flatten();
    if base.is_some_and(|(_, c)| c.forwarder.is_some()) && forwarder.is_none() {
        return Err(module.diagnostic(
            node,
            "a subclass of a variadic exception must forward a fixed set of constructor parameters",
        ));
    }
    let mut names = HashSet::new();
    let mut class_bindings = HashSet::new();
    let mut abstract_methods = base
        .map(|(_, parent)| parent.abstract_methods.clone())
        .unwrap_or_default();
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
    let mut hash = None;
    let mut fields = base
        .map(|(_, base)| base.fields.clone())
        .unwrap_or_default();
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
    let mut needs_object_layout = false;
    let mut builds_python_namespace = false;
    let mut initializer = None;
    // An ordinary class can list its own slots, as a root or beneath fixed classes:
    // each slot is a field of the layout, and one `__init__` leaves unset is unbound.
    let slot_layout = !is_enum && dataclass.is_none() && !exception_layout && !abc && !mapping
        && node.arguments.as_ref().is_none_or(|args| {
            args.keywords.is_empty() && (args.args.is_empty()
                || parents.iter().any(Option::is_some)
                || matches!(args.args.as_ref(), [ast::Expr::Name(name)]
                    if name.id == "object" && graph.resolve(definition.module, &args.args[0]).is_none()))
        });
    if !slot_layout
        && parents.iter().flatten().any(|(_, parent)| {
            parent
                .static_bindings
                .get("__slots__")
                .is_some_and(|value| literal_fixed_slots(value).is_some())
        })
    {
        return Err(module.diagnostic(
            node,
            "subclasses of a fixed slotted class require Python class construction",
        ));
    }
    let mut fixed_slots = None;
    let mut declares_slots = false;
    for (ordinal, statement) in node.body.iter().enumerate() {
        let statement = graph.runtime_class_item(definition.module, statement);
        // A call through an upcast uses its declared layout. Do not erase an
        // override which could select a different callable at runtime.
        let member = match statement {
            ast::Stmt::FunctionDef(f) => Some(f.name.as_str()),
            ast::Stmt::ClassDef(c) => Some(c.name.as_str()),
            ast::Stmt::AnnAssign(a) => a.target.as_name_expr().map(|n| n.id.as_str()),
            ast::Stmt::Assign(a) => a
                .targets
                .first()
                .and_then(ast::Expr::as_name_expr)
                .map(|n| n.id.as_str()),
            _ => None,
        };
        if let Some(name) = member
            && let Some(binding) = base.and_then(|(_, parent)| parent.static_bindings.get(name))
        {
            match (binding, statement) {
                (_, ast::Stmt::Assign(a)) if empty_slots(name, &a.value) => {}
                // The class's own slots replace the tuple it would inherit.
                (_, ast::Stmt::Assign(_)) if name == "__slots__" && slot_layout => {}
                (_, ast::Stmt::FunctionDef(_)) if context_method(name) => {
                    static_bindings.remove(name);
                }
                (ClassValue::Runtime { .. }, ast::Stmt::Assign(_)) => {}
                (ClassValue::Runtime { .. }, ast::Stmt::AnnAssign(assign))
                    if assign.value.is_some() && dataclass.is_none() => {}
                (ClassValue::String(_), ast::Stmt::Assign(assign))
                    if matches!(&*assign.value, ast::Expr::StringLiteral(_)) => {}
                (
                    ClassValue::String(_) | ClassValue::Runtime { .. },
                    ast::Stmt::FunctionDef(method),
                ) if method_kind(graph, definition.module, method, &class_bindings)?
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
                let Some(name) =
                    members.declare(graph, module, definition.module, member, &class_bindings)?
                else {
                    return Ok(None);
                };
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
            ast::Stmt::AnnAssign(_)
                if !is_enum
                    && dataclass.is_none()
                    && !exception_layout
                    && let Some((name, value)) =
                        constant_declaration(graph, definition.module, statement) =>
            {
                let member = name.id.as_str();
                if !names.insert(member.to_owned())
                    || member.starts_with("__")
                    || base.is_some_and(|(_, b)| {
                        b.fields.iter().any(|f| f.name == member)
                            || b.methods.iter().any(|m| m.name.as_str() == member)
                            || b.exception_aliases.contains_key(member)
                    })
                {
                    return Err(
                        module.diagnostic(name, "duplicate or reserved static class binding")
                    );
                }
                let runtime = ClassValue::Runtime {
                    owner: definition,
                    ordinal,
                };
                let binding = if constants::rebound_string(
                    graph,
                    definition,
                    member,
                    value,
                    &declarations.stored_attributes,
                ) {
                    runtime
                } else {
                    constants::value(
                        graph,
                        definition,
                        ordinal,
                        value,
                        &class_bindings,
                        &static_bindings,
                    )?
                    .unwrap_or(runtime)
                };
                class_bindings.insert(member.to_owned());
                static_bindings.insert(member.to_owned(), binding);
            }
            ast::Stmt::AnnAssign(field)
                if !is_enum && (field.value.is_none() || dataclass.is_some()) =>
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
                if base
                    .is_some_and(|(_, base)| base.methods.iter().any(|m| m.name.as_str() == name))
                {
                    return Err(module
                        .diagnostic(field, "a fixed field cannot replace an inherited method"));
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
                        return Err(
                            module.diagnostic(node, "an inherited field cannot be redeclared")
                        );
                    }
                    fields[index] = declared_field;
                } else {
                    fields.push(declared_field);
                }
                names.insert(name.to_owned());
                if field.value.is_some() {
                    class_bindings.insert(name.to_owned());
                }
            }
            // `NAME: T = value` in an ordinary class binds the same class attribute as
            // `NAME = value`. The annotation declares its type and is not evaluated here.
            ast::Stmt::AnnAssign(field)
                if !is_enum
                    && dataclass.is_none()
                    && !exception_layout
                    && field.simple
                    && let (Some(name), Some(value)) =
                        (field.target.as_name_expr(), field.value.as_deref())
                    && !name.id.starts_with("__")
                    && let Some(binding) = if constants::rebound_string(
                        graph,
                        definition,
                        name.id.as_str(),
                        value,
                        &declarations.stored_attributes,
                    ) {
                        Some(ClassValue::Runtime {
                            owner: definition,
                            ordinal,
                        })
                    } else {
                        constants::value(
                        graph,
                        definition,
                        ordinal,
                        value,
                        &class_bindings,
                        &static_bindings,
                    )?
                    .filter(|value| match value {
                        ClassValue::Binding(Binding::Definition(id)) => {
                            !exceptions.contains_key(id)
                        }
                        _ => true,
                    })
                    .or_else(|| {
                        (constants::runtime_expression(value)
                            && exceptions::alias(graph, definition.module, value, exceptions)
                                .is_none())
                        .then_some(ClassValue::Runtime {
                            owner: definition,
                            ordinal,
                        })
                    })
                    } =>
            {
                let member = name.id.as_str();
                if !names.insert(member.to_owned())
                    || base.is_some_and(|(_, b)| {
                        b.fields.iter().any(|f| f.name == member)
                            || b.methods.iter().any(|m| m.name.as_str() == member)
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
            // The immutable CPython constructors initialize the member table, including
            // HTTPMethod's custom repr. Category properties keep their original bodies.
            ast::Stmt::FunctionDef(method)
                if http.is_some() && method.name.as_str() == "__new__"
                    || http == Some(enums::HttpEnum::Method)
                        && method.name.as_str() == "__repr__" => {}
            ast::Stmt::FunctionDef(method) => {
                let abstract_kind =
                    abstract_binding(graph, definition.module, method, &class_bindings);
                // An abstract method with a real body is also compiled, for `super()`.
                let abstract_method = abstract_kind.is_some();
                let declaration_only = method.body.iter().all(|stmt| {
                    matches!(stmt, ast::Stmt::Pass(_))
                        || matches!(stmt, ast::Stmt::Expr(value) if matches!(&*value.value, ast::Expr::StringLiteral(_) | ast::Expr::EllipsisLiteral(_)))
                });
                if !abstract_method && !graph.includes_method(definition.module, method) {
                    abstract_methods.remove(method.name.as_str());
                    continue;
                }
                if method.type_params.is_some() {
                    let postponed = imre_ast::future_annotations(&module.parsed.syntax().body);
                    use crate::frontend::function_scope::{
                        TypeParameterScope, type_parameter_scope,
                    };
                    match type_parameter_scope(method, postponed, true, None) {
                        Some(TypeParameterScope::MethodClosure) => {
                            let name = method.name.to_string();
                            if !names.insert(name.clone()) {
                                return Err(module.diagnostic(method, "duplicate class binding"));
                            }
                            class_bindings.insert(name);
                            graph.class_layout_error.borrow_mut().get_or_insert_with(|| {
                                module.diagnostic(method, "generic method requires a registered type-parameter scope")
                                    .classified(Kind::ScopedClassLayout)
                            });
                            continue;
                        }
                        Some(TypeParameterScope::Function) if postponed => {
                            graph.needs_object_runtime.set(true);
                        }
                        _ => {}
                    }
                    return Err(module.diagnostic(method, "method type parameters are unsupported"));
                }
                let name = method.name.as_str();
                if base.is_some_and(|(_, base)| base.fields.iter().any(|field| field.name == name))
                {
                    return Err(module
                        .diagnostic(method, "a method cannot replace an inherited fixed field"));
                }
                if abstract_method && declaration_only {
                    if name.starts_with("__") && !name.ends_with("__") {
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
                    if !abc {
                        return Err(module.diagnostic(
                            method,
                            "an abstract record method must be a declaration on an ABC",
                        ));
                    }
                    abstract_methods.insert(name.to_owned());
                    if !names.insert(name.to_owned()) {
                        return Err(module.diagnostic(method, "duplicate abstract method"));
                    }
                    class_bindings.insert(name.to_owned());
                    continue;
                } else if abstract_method {
                    if !abc || name.starts_with("__") {
                        return Err(module.diagnostic(
                            method,
                            "an abstract record method with a body must be a public method on an ABC",
                        ));
                    }
                    abstract_methods.insert(name.to_owned());
                } else {
                    abstract_methods.remove(name);
                }
                if name == "__hash__" && dataclass.is_some_and(|d| d.frozen && d.eq) {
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
                if matches!(name, "__dir__" | "__next__")
                    || (name == "__del__" && graph.command_startup.is_none())
                {
                    // These hooks use the Python class namespace. Continue checking the
                    // other declarations before selecting its object representation.
                    graph
                        .class_layout_error
                        .borrow_mut()
                        .get_or_insert_with(|| {
                            module
                                .diagnostic(
                                    method,
                                    &format!("custom {name} requires native class construction"),
                                )
                                .classified(Kind::ScopedClassLayout)
                        });
                    needs_object_layout = true;
                    class_bindings.insert(name.to_owned());
                    continue;
                }
                if name == "__del__" && graph.command_startup.is_some() {
                    let error =
                        module.diagnostic(method, "class finalizers require the object runtime");
                    return Err(error.classified(Kind::ClassLayout));
                }
                let async_iterator = name == "__aiter__"
                    && method.is_async
                    && imre_ast::code_flags::is_generator(&method.body);
                let unary_protocol = async_iterator
                    || matches!(
                        name,
                        "__str__"
                            | "__repr__"
                            | "__bool__"
                            | "__index__"
                            | "__iter__"
                            | "__copy__"
                    )
                    || crate::frontend::special_methods::unary(name)
                    || (mapping && name == "__len__");
                if name.starts_with("__")
                    && !matches!(
                        name,
                        "__init__" | "__call__" | "__fspath__" | "__getitem__" | "__setitem__"
                    )
                    && !(name == "__getattr__" && graph.is_http_handler(definition))
                    && !unary_protocol
                    && !context_method(name)
                    && !(mapping && name == "__contains__")
                    && !(name == "__post_init__" && dataclass.is_some())
                    && !crate::frontend::special_methods::admitted(name)
                    // A property of this name is what `instance.__dict__` reads; nothing
                    // else in a fixed layout consults the attribute.
                    && !(name == "__dict__"
                        && matches!(
                            method_kind(graph, definition.module, method, &class_bindings),
                            Ok(MethodKind::Property)
                        ))
                {
                    return Err(module.diagnostic(
                        method,
                        &format!("unsupported special method \"{name}\" on a fixed-layout class"),
                    ));
                }
                let kind = if let Some(kind) = abstract_kind {
                    kind
                } else if let [decorator] = method.decorator_list.as_slice()
                    && unittest_skip_decorator(
                        graph,
                        definition.module,
                        decorator,
                        Some(&class_bindings),
                    )?
                    .is_some()
                {
                    // The public decorator can wrap even a direct method call and evaluates
                    // its arguments while the class namespace is being constructed.
                    let error = module.diagnostic(
                        decorator,
                        "unittest method skips require native class construction",
                    );
                    graph
                        .class_layout_error
                        .borrow_mut()
                        .get_or_insert(error.classified(Kind::ClassLayout));
                    graph.require_fallback_calls();
                    decorators.has_runtime_method = true;
                    MethodKind::Instance
                } else {
                    match method_kind(graph, definition.module, method, &class_bindings) {
                        Err(error)
                            if graph.command_startup.is_none() && !name.starts_with("__") =>
                        {
                            // An arbitrary decorator may bind a descriptor or a non-callable.
                            // Preserve the class name without inventing a fixed method slot.
                            if method.decorator_list.iter().any(|decorator| {
                                source_method_factory(
                                    graph,
                                    definition.module,
                                    decorator,
                                    &class_bindings,
                                )
                            }) {
                                // The class builder evaluates the factory and binds its result.
                                graph
                                    .class_layout_error
                                    .borrow_mut()
                                    .get_or_insert(error.clone().classified(Kind::ClassLayout));
                                graph.check_method_factories.set(true);
                                decorators.has_runtime_method = true;
                            }
                            decorators.unsupported.get_or_insert(error);
                            if !names.insert(name.to_owned()) {
                                return Err(module.diagnostic(
                                    method,
                                    &format!("duplicate class member {name:?}"),
                                ));
                            }
                            class_bindings.insert(name.to_owned());
                            continue;
                        }
                        kind => kind?,
                    }
                };
                if name == "__call__" && kind != MethodKind::Instance {
                    return Err(module.diagnostic(
                        method,
                        "a fixed callable record requires an instance __call__ method",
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
                let receiver = match kind {
                    MethodKind::Instance
                        if method.name.as_str() == "__init__" && forwarder.is_some() =>
                    {
                        forwarder.as_ref().map(|plan| plan.receiver.as_str())
                    }
                    MethodKind::Instance | MethodKind::Property | MethodKind::PropertySetter => {
                        Some("self")
                    }
                    MethodKind::Class => Some("cls"),
                    MethodKind::Static => None,
                };
                if let Some(receiver) = receiver
                    && first.is_none_or(|parameter| parameter.name().as_str() != receiver)
                {
                    return Err(module.diagnostic(
                        method,
                        &format!(
                            "this method's first positional parameter must be named {receiver:?}"
                        ),
                    ));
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
                builds_python_namespace |= async_iterator;
                if name == "__init__" {
                    if kind != MethodKind::Instance {
                        return Err(
                            module.diagnostic(method, "__init__ must be an instance method")
                        );
                    }
                    initializer = Some(methods.len());
                }
                let mut binding = if matches!(source, Cow::Borrowed(_)) {
                    ClassMethod {
                        name: method.name.clone(),
                        function: MethodSource::Parsed(
                            (*module.parsed).clone(),
                            AstNodeRef::new(&module.parsed, method),
                        ),
                    }
                } else {
                    method.clone().into()
                };
                if forwarder.is_some() {
                    mangle_fields(node.name.as_str(), binding.function.make_mut(), |_| true);
                }
                methods.push(binding);
                method_kinds.push(kind);
                class_bindings.insert(name.to_owned());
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
                for (index, operand) in accessors.iter().enumerate() {
                    let Some(accessor) = operand.as_name_expr() else {
                        // Reading a write-only property raises through the Python descriptor.
                        builds_python_namespace |= index == 0;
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
                        if !class_bindings.contains(accessor)
                            && let Some(Binding::Definition(id)) =
                                graph.resolve(definition.module, operand)
                            && graph.modules[id.module].parsed.syntax().body[id.statement]
                                .is_function_def_stmt()
                        {
                            // The class captures the existing function from its defining module.
                            builds_python_namespace = true;
                            continue;
                        }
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
            // `__radd__ = __add__` gives one operator method a second protocol name, and
            // `__str__ = __repr__` makes the representation the text as well. The reverse
            // stays refused: a representation is found by its `def`.
            ast::Stmt::Assign(assign)
                if let [ast::Expr::Name(name)] = assign.targets.as_slice()
                    && let ast::Expr::Name(source) = &*assign.value
                    && ((crate::frontend::special_methods::template(name.id.as_str())
                        && crate::frontend::special_methods::template(source.id.as_str()))
                        || (name.id.as_str() == "__str__" && source.id.as_str() == "__repr__"))
                    && let Some(index) = methods
                        .iter()
                        .position(|method| method.name.as_str() == source.id.as_str())
                    && method_kinds[index] == MethodKind::Instance =>
            {
                if !names.insert(name.id.to_string()) {
                    return Err(module.diagnostic(name, "duplicate class binding"));
                }
                methods.push(ClassMethod {
                    name: ast::Identifier::new(name.id.as_str(), name.range),
                    function: methods[index].function.clone(),
                });
                method_kinds.push(MethodKind::Instance);
                class_bindings.insert(name.id.to_string());
            }
            // `__hash__ = None` only removes hashing, which a fixed class never inherits.
            ast::Stmt::Assign(assign)
                if matches!(assign.targets.as_slice(), [ast::Expr::Name(name)]
                    if name.id.as_str() == "__hash__")
                    && assign.value.is_none_literal_expr()
                    && dataclass.is_none() => {}
            ast::Stmt::Assign(assign)
                if let [ast::Expr::Name(name)] = assign.targets.as_slice()
                    && let Some(binding) = if dataclass.is_none()
                        && !exception_layout
                        && constants::rebound_string(
                        graph,
                        definition,
                        name.id.as_str(),
                        &assign.value,
                        &declarations.stored_attributes,
                    ) {
                        Some(ClassValue::Runtime {
                            owner: definition,
                            ordinal,
                        })
                    } else {
                        constants::value(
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
                    })
                    } =>
            {
                let member = name.id.as_str();
                let protocol = context_method(member);
                let literal_slots = (member == "__slots__" && slot_layout)
                    .then(|| match &*assign.value {
                        ast::Expr::Tuple(_) => literal_fixed_slots(&binding).map(<[_]>::to_vec),
                        // A list is ordinary mutable class data, so read its spelling.
                        ast::Expr::List(list) => list
                            .elts
                            .iter()
                            .map(|name| {
                                let name = name.as_string_literal_expr()?;
                                Some(name.value.to_str().to_owned())
                            })
                            .collect::<Option<Vec<_>>>()
                            .filter(|names| slot_names(names)),
                        _ => None,
                    })
                    .flatten();
                let slots = empty_slots(member, &assign.value) || literal_slots.is_some();
                // Positional class patterns are refused, so this is only data.
                // A dataclass would otherwise generate its own.
                let match_args = member == "__match_args__"
                    && dataclass.is_none()
                    && matches!(&*assign.value, ast::Expr::Tuple(tuple)
                        if tuple.elts.iter().all(ast::Expr::is_string_literal_expr));
                if !names.insert(member.to_owned())
                    || (member.starts_with("__")
                        && member != "__doc__"
                        && !protocol
                        && !slots
                        && !match_args)
                    || base.is_some_and(|(_, b)| {
                        b.fields.iter().any(|f| f.name == member)
                            || (!protocol && b.methods.iter().any(|m| m.name.as_str() == member))
                            || b.exception_aliases.contains_key(member)
                    })
                {
                    return Err(
                        module.diagnostic(name, "duplicate or reserved static class binding")
                    );
                }
                if let Some(values) = literal_slots {
                    fixed_slots = Some(values);
                }
                declares_slots |= slots;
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
            ast::Stmt::Assign(assign)
                if !graph.entry_profile.requires_fixed_entry()
                    && dataclass.is_none()
                    && !exception_layout
                    && assign.targets.len() > 1
                    && assign.targets.iter().all(|target| target.is_name_expr()) =>
            {
                // A chained class assignment publishes the same evaluated value under each name.
                return Ok(None);
            }
            ast::Stmt::Expr(value) if matches!(&*value.value, ast::Expr::StringLiteral(_)) => {}
            ast::Stmt::ClassDef(nested) if !is_enum && dataclass.is_none() && !exception_layout => {
                let name = nested.name.as_str();
                if !names.insert(name.to_owned()) {
                    return Err(module.diagnostic(nested, "duplicate class binding"));
                }
                class_bindings.insert(name.to_owned());
                graph
                    .class_layout_error
                    .borrow_mut()
                    .get_or_insert_with(|| {
                        module
                            .diagnostic(nested, "nested classes require native class construction")
                            .classified(Kind::ClassLayout)
                    });
            }
            ast::Stmt::Pass(_) => {}
            // TYPE_CHECKING is False at runtime, so this suite binds nothing.
            ast::Stmt::If(branch)
                if branch.elif_else_clauses.is_empty()
                    && !guard_root(&branch.test)
                        .is_some_and(|name| class_bindings.contains(name))
                    && graph.resolve(definition.module, &branch.test)
                        == Some(Binding::Intrinsic(Intrinsic::TypeChecking)) => {}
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
                // Class layout cannot select a method until the class suite runs.
                // The object emitter evaluates the test and binds only the chosen definitions.
                let error = module.diagnostic(
                    branch,
                    "conditional method definitions require native class construction",
                );
                return Err(error.classified(Kind::ClassLayout));
            }
            ast::Stmt::Assign(assign)
                if module.bundled
                    && !graph.entry_profile.requires_fixed_entry()
                    && matches!(assign.targets.as_slice(), [ast::Expr::Name(_)])
                    && let ast::Expr::Name(value) = assign.value.as_ref()
                    && class_bindings.contains(value.id.as_str()) =>
            {
                return Err(module
                    .diagnostic(value, "class namespace aliases require object lowering")
                    .classified(Kind::ScopedClassLayout));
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
                    annotation: annotation.clone(),
                    weak_proxy: false,
                    default: None,
                    kw_only: false,
                    repr: true,
                    compare: true,
                });
            }
        }
    }
    // A store to a property calls its setter, so it declares no field.
    let accessor = |(method, kind): (&ClassMethod, &MethodKind)| {
        matches!(kind, MethodKind::Property | MethodKind::PropertySetter)
            .then(|| method.name.to_string())
    };
    let properties = methods
        .iter()
        .zip(&method_kinds)
        .filter_map(accessor)
        .chain(
            parents
                .iter()
                .flatten()
                .flat_map(|(_, parent)| parent.methods.iter().zip(&parent.method_kinds))
                .filter_map(accessor),
        )
        .collect::<HashSet<_>>();
    let mut open_parameter_field = false;
    let constructor_fields = !is_enum && dataclass.is_none();
    if constructor_fields && let Some(init) = initializer {
        let infer = fields.len() == inherited_fields.len();
        inheritance::annotated_fields(graph, definition.module, &methods[init], &mut fields);
        if infer {
            init_mappings::infer(graph, definition.module, init, &mut methods, &mut fields);
        }
        // A class-level annotation declares one field. It does not close the layout:
        // the initializer may still assign others.
        let declared = if infer { 0 } else { fields.len() };
        let (open, universal) = inheritance::infer_fields(
            graph,
            definition.module,
            &methods[init],
            &mut fields,
            !graph.strict(),
        );
        open_parameter_field = infer && open;
        // A write to inherited or local class data creates an instance shadow.
        let mut index = 0;
        fields.retain(|f| {
            index += 1;
            index <= declared
                || !matches!(
                    static_bindings.get(&f.name),
                    Some(ClassValue::Runtime { .. })
                )
        });
        // A property assigned in __init__ runs its setter; it is a field only when inherited as one.
        let mut index = 0;
        fields.retain(|f| {
            index += 1;
            index <= declared
                || !properties.contains(&f.name)
                || inherited_fields.iter().any(|i| i.name == f.name)
        });
        if open_parameter_field
            && base.is_none()
            && !exception_layout
            && fields.iter().all(|field| universal.contains(&field.name))
        {
            // A class whose only state is untyped constructor arguments keeps the
            // object representation it had before the universal word.
            fields.clear();
        }
    }
    // A subclass without slots of its own, an exception and a class beneath one
    // without slots all keep a `__dict__`.
    let slotted = !exception_layout
        && (declares_slots || dataclass.is_some_and(|options| options.slots))
        && parents.iter().flatten().all(|(_, parent)| parent.slotted);
    // A slot needs the type of a field: one the class annotates or `__init__` assigns,
    // or one a base stores, which a repeated slot name shares. Without a `__dict__`
    // the class stores nothing else.
    let own_slots = fixed_slots.as_deref().unwrap_or_default();
    let stores_more = slotted
        && fields[inherited_fields.len().min(fields.len())..]
            .iter()
            .any(|field| !own_slots.contains(&field.name));
    if match &fixed_slots {
        Some(slots) => {
            stores_more
                || slots
                    .iter()
                    .any(|name| !fields.iter().any(|field| &field.name == name))
                || slots.iter().any(|name| class_bindings.contains(name))
        }
        // Empty slots beneath slotted classes leave no room for a field of the class.
        None => stores_more && declares_slots && parents.iter().any(Option::is_some),
    } {
        return Err(module.diagnostic(node, "fixed slots must exactly match the class's initialized fields and cannot conflict with class members"));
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
    let initializer = if generated_initializer {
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
            && fields.len() == base.fields.len()
            && let Some(init) = base.initializer
        {
            let index = methods.len();
            methods.push(base.methods[init].clone());
            method_kinds.push(MethodKind::Instance);
            method_origins.push(base.method_origins[init]);
            Some(index)
        } else if fields.is_empty() {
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
        // A trailing independent root follows the entire primary lineage in the MRO.
        bases.push(id);
        bases.extend_from_slice(&base.bases);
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
    let hook_writes = |name: &str, inherited: Option<&init_hooks::Hook>| {
        init_hooks::method_writes(
            graph,
            &methods,
            &method_kinds,
            &method_origins,
            name,
            inherited,
        )
    };
    for (name, expected) in &init_hooks {
        if names.contains(name) {
            let actual = hook_writes(name, Some(expected));
            if actual.transpose()?.as_ref() != Some(&expected.writes) {
                return Err(module.diagnostic(
                    node,
                    "an initializer hook override must initialize the same fields",
                ));
            }
        }
    }
    let base_exposes_self = base.is_some_and(|(_, parent)| parent.init_exposes_self);
    let mut init_exposes_self = base_exposes_self;
    let mut unbound = Vec::new();
    if let Some(initializer) = initializer
        && method_origins[initializer] == definition
        // An object-backed class can create new instance fields in its initializer.
        && !needs_object_layout
        // A proven forwarding exception constructor writes each field through its plan.
        && forwarder.is_none()
    {
        if open_parameter_field && fields.is_empty() && base.is_none() && !exception_layout {
            return Ok(None);
        }
        let (exposes, presence) = check_initializer(
            module,
            &methods[initializer],
            InitializerFields {
                constructor_fields,
                declared: &fields,
                properties: &properties,
                bindings: &static_bindings,
                inherited: if generated_initializer {
                    &[]
                } else {
                    inherited_fields
                },
                exposes_self: base_exposes_self,
                // Generated value behavior (dataclass comparison, repr, enum members)
                // reads every field without a presence test, so those classes keep
                // the straight-line rules.
                ordinary: !graph.strict() && !exception_layout && dataclass.is_none() && !is_enum,
                progress: InitializerProgress::default(),
            },
            exception_layout,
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
            |name| hook_writes(name, None),
        )?;
        init_exposes_self |= exposes;
        unbound = presence;
    }
    // A field the initializer is not proved to set is followed by its presence word.
    for name in unbound {
        let name = presence_field(&name);
        if fields.iter().any(|field| field.name == name) {
            continue;
        }
        fields.push(Field {
            module: definition.module,
            name,
            annotation: ast::Expr::Name(ast::ExprName {
                node_index: ast::AtomicNodeIndex::NONE,
                range: ruff_text_size::TextRange::default(),
                id: ast::name::Name::new_static("bool"),
                ctx: ast::ExprContext::Load,
            }),
            weak_proxy: false,
            default: None,
            kw_only: false,
            repr: false,
            compare: false,
        });
    }
    // Finish validating the declaration before constructing its Python namespace.
    if builds_python_namespace {
        return Ok(None);
    }
    Ok(Some(Class {
        definition,
        skip_decorators,
        forwarder,
        name: node.name.as_str().to_owned(),
        init_hooks,
        init_exposes_self,
        node: source.clone(),
        fields,
        toml_hash: hash.is_some(),
        methods,
        method_kinds,
        method_origins,
        storage_base: base.map(|(id, _)| id),
        bases,
        combined: parents.iter().flatten().any(|(_, parent)| parent.combined),
        abstract_methods,
        abc,
        mapping,
        dataclass,
        enum_members,
        exception_aliases,
        static_bindings,
        slotted,
        generated_initializer,
        initializer,
    }))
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
    if !matches!(&*call.func, ast::Expr::Name(n) if n.id == "property")
        || graph.resolve(module, &call.func).is_some()
        || !call.arguments.keywords.is_empty()
    {
        return None;
    }
    let args = call.arguments.args.as_ref();
    ((1..=2).contains(&args.len())
        && args
            .iter()
            .all(|arg| arg.is_name_expr() || arg.is_none_literal_expr()))
    .then_some(args)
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
        if !matches!(&*c.func, ast::Expr::Name(n) if n.id == "staticmethod")
            || locals.contains("staticmethod")
            || graph.resolve(module, &c.func).is_some()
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

/// How an `@abstractmethod` binds, alone or inside one builtin descriptor.
fn abstract_binding(
    graph: &SourceGraph,
    module: usize,
    method: &ast::StmtFunctionDef,
    class_names: &HashSet<String>,
) -> Option<MethodKind> {
    let marker = |decorator: &ast::Decorator| {
        graph.resolve(module, &decorator.expression)
            == Some(Binding::Intrinsic(Intrinsic::AbstractMethod))
    };
    match method.decorator_list.as_slice() {
        [decorator] => marker(decorator).then_some(MethodKind::Instance),
        [outer, inner] if marker(inner) && graph.resolve(module, &outer.expression).is_none() => {
            let name = outer.expression.as_name_expr()?.id.as_str();
            let kind = match name {
                "property" => MethodKind::Property,
                "classmethod" => MethodKind::Class,
                "staticmethod" => MethodKind::Static,
                _ => return None,
            };
            (!class_names.contains(name)).then_some(kind)
        }
        _ => None,
    }
}

/// Only these sealed descriptors affect binding; arbitrary decorators still cannot run.
pub(crate) fn method_kind(
    graph: &SourceGraph,
    module_id: usize,
    method: &ast::StmtFunctionDef,
    class_names: &HashSet<String>,
) -> Result<MethodKind, Diagnostic> {
    let module = &graph.modules[module_id];
    let unsupported = |error: Diagnostic| {
        Err(if graph.command_startup.is_some() {
            error.classified(Kind::ClassLayout)
        } else {
            error
        })
    };
    let [decorator] = method.decorator_list.as_slice() else {
        return if method.decorator_list.is_empty() {
            Ok(MethodKind::Instance)
        } else {
            unsupported(module.diagnostic(method, "method decorators cannot be stacked"))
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
        && graph.resolve(module_id, &decorator.expression).is_none()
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
    unsupported(module.diagnostic(
        decorator,
        "unsupported method decorator on a fixed-layout class",
    ))
}

pub(crate) fn receiver_field<'a>(expr: &'a ast::Expr, receiver: &str) -> Option<&'a str> {
    let attr = expr.as_attribute_expr()?;
    (attr.value.as_name_expr()?.id == receiver).then(|| attr.attr.as_str())
}

/// An annotated store contributes to the fixed constructor only for a direct receiver field.
pub(crate) fn initializer_assignment<'s>(
    initializer: &ast::StmtFunctionDef,
    statement: &'s ast::Stmt,
) -> Option<(&'s [ast::Expr], &'s ast::Expr)> {
    if let ast::Stmt::AnnAssign(assignment) = statement {
        let receiver = initializer.parameters.iter_non_variadic_params().next()?;
        receiver_field(&assignment.target, receiver.name().as_str())?;
    }
    imre_ast::assignment_parts(statement)
}

struct InitializerFields<'a> {
    constructor_fields: bool,
    properties: &'a HashSet<String>,
    declared: &'a [Field],
    exposes_self: bool,
    inherited: &'a [Field],
    bindings: &'a HashMap<String, ClassValue>,
    /// Accept an initializer the straight-line rules do not cover, with presence
    /// words for the fields it is not proved to set.
    ordinary: bool,
    progress: InitializerProgress,
}

/// The name, value and annotation of a class-body statement that binds class data:
/// `NAME = value`, or `NAME: T = value`, which binds the same attribute.
pub(crate) fn data_assignment(
    statement: &ast::Stmt,
) -> Option<(&ast::ExprName, &ast::Expr, Option<&ast::Expr>)> {
    match statement {
        ast::Stmt::Assign(assign) => match assign.targets.as_slice() {
            [ast::Expr::Name(name)] => Some((name, &assign.value, None)),
            _ => None,
        },
        ast::Stmt::AnnAssign(assign) => Some((
            assign.target.as_name_expr()?,
            assign.value.as_deref()?,
            Some(&assign.annotation),
        )),
        _ => None,
    }
}

/// The type an annotation declares for class data, with `ClassVar[...]` and `Final[...]`
/// taken off. A bare `ClassVar` or `Final` declares none: the value decides.
pub(crate) fn declared_data_type<'a>(
    graph: &SourceGraph,
    module: crate::modules::ModuleId,
    annotation: &'a ast::Expr,
) -> Option<&'a ast::Expr> {
    let (marker, inner) = match annotation {
        ast::Expr::Subscript(subscript) => (&*subscript.value, Some(&*subscript.slice)),
        marker => (marker, None),
    };
    let resolved = graph.resolve_type(module, marker);
    let postponed = resolved.is_none()
        && imre_ast::future_annotations(&graph.modules[module].parsed.syntax().body);
    let written = |expected: &str| {
        postponed
            && match marker {
                ast::Expr::Name(name) => name.id == expected,
                ast::Expr::Attribute(attribute) => attribute.attr.as_str() == expected,
                _ => false,
            }
    };
    let wrapper = matches!(
        resolved,
        Some(Binding::Intrinsic(Intrinsic::ClassVar | Intrinsic::Final))
    ) || written("ClassVar")
        || written("Final");
    if wrapper { inner } else { Some(annotation) }
}

/// `NAME: Final = 0`, `NAME: Final[int] = 0` and `NAME: ClassVar[int] = 0` declare class
/// data. A scalar literal has exactly its declared type, so no other context is needed.
pub(crate) fn constant_declaration<'a>(
    graph: &SourceGraph,
    module: crate::modules::ModuleId,
    statement: &'a ast::Stmt,
) -> Option<(&'a ast::ExprName, &'a ast::Expr)> {
    let ast::Stmt::AnnAssign(declaration) = statement else {
        return None;
    };
    let name = declaration.target.as_name_expr()?;
    let value = declaration.value.as_deref()?;
    let kind = match value {
        ast::Expr::NumberLiteral(number) => match number.value {
            ast::Number::Int(_) => "int",
            ast::Number::Float(_) => "float",
            ast::Number::Complex { .. } => return None,
        },
        ast::Expr::BooleanLiteral(_) => "bool",
        ast::Expr::StringLiteral(_) => "str",
        ast::Expr::BytesLiteral(_) => "bytes",
        _ => return None,
    };
    let (marker, inner) = match &*declaration.annotation {
        ast::Expr::Subscript(subscript) => (&*subscript.value, Some(&*subscript.slice)),
        marker => (marker, None),
    };
    let resolved = graph.resolve_type(module, marker);
    // A postponed annotation never runs, so its marker may be imported for type checkers only.
    let postponed = resolved.is_none()
        && imre_ast::future_annotations(&graph.modules[module].parsed.syntax().body);
    let written = |expected: &str| {
        postponed
            && marker
                .as_name_expr()
                .is_some_and(|name| name.id == expected)
    };
    let class_variable =
        resolved == Some(Binding::Intrinsic(Intrinsic::ClassVar)) || written("ClassVar");
    let constant = resolved == Some(Binding::Intrinsic(Intrinsic::Final)) || written("Final");
    if !class_variable && !constant {
        return None;
    }
    match inner {
        Some(inner) => inner.as_name_expr()?.id.as_str() == kind,
        None => !class_variable,
    }
    .then_some((name, value))
}

/// The name a `NAME` or `module.NAME` guard reads first.
fn guard_root(test: &ast::Expr) -> Option<&str> {
    match test {
        ast::Expr::Name(name) => Some(name.id.as_str()),
        ast::Expr::Attribute(attribute) => guard_root(&attribute.value),
        _ => None,
    }
}

/// A constructor branch which only rebinds locals or raises leaves field initialization
/// unchanged. Methods it calls on the receiver are returned for the caller to check.
fn local_branch<'a>(
    statement: &'a ast::Stmt,
    receiver: &str,
    initialized: &HashSet<&str>,
    hook_calls: &mut Vec<&'a str>,
) -> bool {
    let hidden = |expression: &ast::Expr| {
        let mut self_use = SelfUse(receiver, None, initialized);
        self_use.visit_expr(expression);
        self_use.1.is_none()
    };
    match statement {
        ast::Stmt::If(branch) => {
            hidden(&branch.test)
                && branch
                    .elif_else_clauses
                    .iter()
                    .all(|clause| clause.test.as_ref().is_none_or(&hidden))
                && branch
                    .body
                    .iter()
                    .chain(branch.elif_else_clauses.iter().flat_map(|c| &c.body))
                    .all(|inner| local_branch(inner, receiver, initialized, hook_calls))
        }
        ast::Stmt::Assign(assign) => {
            if !assign.targets.iter().all(
                |target| matches!(target, ast::Expr::Name(name) if name.id.as_str() != receiver),
            ) {
                return false;
            }
            if hidden(&assign.value) {
                return true;
            }
            let called = init_hooks::receiver_call(&assign.value, receiver, true);
            hook_calls.extend(called);
            called.is_some()
        }
        ast::Stmt::Raise(raise) => {
            raise.exc.as_deref().is_none_or(&hidden) && raise.cause.as_deref().is_none_or(&hidden)
        }
        ast::Stmt::Expr(value) => value.value.is_string_literal_expr(),
        ast::Stmt::Pass(_) => true,
        _ => false,
    }
}

/// The fields a block assigns on every path that falls off its end, or `None`
/// inside when every path raises or returns. A bare return needs the whole
/// layout assigned. The outer `None` means the block needs more than definite
/// assignment: another statement, an early use of `self`, or a field that only
/// some paths assign.
fn assigned_fields<'a>(
    body: &'a [ast::Stmt],
    receiver: &'a str,
    declared: &HashSet<&str>,
    properties: &HashSet<String>,
    exposes: &mut bool,
    initialized: &HashSet<&'a str>,
) -> Option<Option<HashSet<&'a str>>> {
    let mut available = initialized.clone();
    let hidden = |expression: &'a ast::Expr, available: &HashSet<&'a str>| {
        let mut self_use = SelfUse(receiver, None, available);
        self_use.visit_expr(expression);
        self_use.1.is_none()
    };
    for statement in body {
        match statement {
            ast::Stmt::Assign(_) | ast::Stmt::AnnAssign(_) => {
                let (targets, value) = match statement {
                    ast::Stmt::Assign(assign) => (assign.targets.iter().collect(), &*assign.value),
                    ast::Stmt::AnnAssign(assign) => {
                        (vec![&*assign.target], assign.value.as_deref()?)
                    }
                    _ => unreachable!(),
                };
                if !hidden(value, &available) {
                    return None;
                }
                for target in targets {
                    match target {
                        ast::Expr::Name(name) if name.id.as_str() != receiver => {}
                        // A setter is user code: it needs the whole layout.
                        ast::Expr::Attribute(field)
                            if matches!(&*field.value, ast::Expr::Name(name) if name.id == receiver)
                                && properties.contains(field.attr.as_str())
                                && declared.is_subset(&available) =>
                        {
                            *exposes = true;
                        }
                        ast::Expr::Attribute(field)
                            if matches!(&*field.value, ast::Expr::Name(name) if name.id == receiver)
                                && declared.contains(field.attr.as_str())
                                && available.insert(field.attr.as_str()) => {}
                        _ => return None,
                    }
                }
            }
            ast::Stmt::If(branch) => {
                let exhaustive = branch
                    .elif_else_clauses
                    .last()
                    .is_some_and(|clause| clause.test.is_none());
                let tests = std::iter::once(&*branch.test).chain(
                    branch
                        .elif_else_clauses
                        .iter()
                        .filter_map(|clause| clause.test.as_ref()),
                );
                for test in tests {
                    if !hidden(test, &available) {
                        return None;
                    }
                }
                let mut paths = Vec::new();
                for block in std::iter::once(&branch.body)
                    .chain(branch.elif_else_clauses.iter().map(|clause| &clause.body))
                {
                    paths.extend(assigned_fields(
                        block, receiver, declared, properties, exposes, &available,
                    )?);
                }
                if !exhaustive {
                    paths.push(HashSet::new());
                }
                let Some(first) = paths.first() else {
                    return Some(None);
                };
                if paths.iter().any(|path| path != first) {
                    return None;
                }
                available.extend(first.iter().copied());
            }
            ast::Stmt::Return(value) => {
                return (value
                    .value
                    .as_deref()
                    .is_none_or(ast::Expr::is_none_literal_expr)
                    && declared.is_subset(&available))
                .then_some(None);
            }
            ast::Stmt::Raise(raise) => {
                let silent = raise
                    .exc
                    .as_deref()
                    .into_iter()
                    .chain(raise.cause.as_deref())
                    .all(|expression| hidden(expression, &available));
                return silent.then_some(None);
            }
            ast::Stmt::Expr(value) if value.value.is_string_literal_expr() => {}
            ast::Stmt::Pass(_) => {}
            _ => return None,
        }
    }
    Some(Some(available.difference(initialized).copied().collect()))
}

/// What the statement-by-statement rules of [`scan_initializer`] had established
/// when they stopped.
#[derive(Default)]
struct InitializerProgress {
    /// The fields assigned by the statements checked so far.
    proven: HashSet<String>,
    /// Whether those statements include the base initializer call.
    called_super: bool,
    /// Own fields still unset at a call of a base initializer that exposes self.
    late: Vec<String>,
}

impl InitializerProgress {
    fn record(&mut self, initialized: &HashSet<&str>, called_super: bool) {
        self.proven = initialized.iter().map(|name| (*name).to_owned()).collect();
        self.called_super = called_super;
    }
}

/// Checks that a constructor initializes the layout before user code can see it,
/// and reports whether the initialized instance escapes to a callback, together
/// with the fields that need a presence word.
///
/// Under `layout.ordinary` an initializer that the straight-line rules do not cover
/// is still accepted: its statements from the first uncovered one on run as an
/// ordinary method body. An inherited field keeps what its own class established:
/// the base initializer has run by then, or the field carries a presence word.
/// Each of the class's own fields that the covered statements do not set gets a
/// presence word, and every read of it tests that word.
fn check_initializer(
    module: &SourceModule,
    initializer: &ast::StmtFunctionDef,
    mut layout: InitializerFields<'_>,
    exception_layout: bool,
    hooks: &mut init_hooks::Hooks,
    direct_base: impl Fn(&ast::ExprCall) -> bool,
    lookup: impl Fn(&str) -> Option<Result<Vec<String>, String>>,
) -> Result<(bool, Vec<String>), String> {
    let result = scan_initializer(
        module,
        initializer,
        &mut layout,
        exception_layout,
        hooks,
        direct_base,
        lookup,
    );
    let InitializerFields {
        declared: fields,
        inherited,
        ordinary,
        progress,
        ..
    } = layout;
    let failure = match result {
        // A base initializer that exposes self ran before the late fields were set.
        Ok(exposes) => return Ok((exposes || !progress.late.is_empty(), progress.late)),
        Err(failure) if !ordinary => return Err(failure),
        Err(failure) => failure,
    };
    let guarded = |name: &str| {
        is_presence_field(name)
            || inherited
                .iter()
                .any(|field| field.name == presence_field(name))
    };
    // Python raises TypeError when `__init__` returns a value, a generator or a
    // coroutine; an ordinary method body would return it silently.
    if initializer.is_async
        || crate::analysis::explicit_returns(initializer)
            .iter()
            .any(|exit| {
                exit.value
                    .as_deref()
                    .is_some_and(|value| !value.is_none_literal_expr())
            })
        || ruff_python_ast::helpers::any_over_body(&initializer.body, |expr| {
            matches!(expr, ast::Expr::Yield(_) | ast::Expr::YieldFrom(_))
        })
    {
        return Err(failure);
    }
    // Nothing would establish an inherited field that has no presence word.
    if !progress.called_super && inherited.iter().any(|field| !guarded(&field.name)) {
        return Err(failure);
    }
    let mut unbound = fields
        .iter()
        .skip(inherited.len())
        .filter(|field| {
            !progress.proven.contains(&field.name) && !progress.late.contains(&field.name)
        })
        .map(|field| field.name.clone())
        .collect::<Vec<_>>();
    unbound.extend(progress.late);
    Ok((true, unbound))
}

/// The straight-line rules of [`check_initializer`]. `layout.progress` records what
/// the statements before the first failure establish.
fn scan_initializer(
    module: &SourceModule,
    initializer: &ast::StmtFunctionDef,
    layout: &mut InitializerFields<'_>,
    exception_layout: bool,
    hooks: &mut init_hooks::Hooks,
    direct_base: impl Fn(&ast::ExprCall) -> bool,
    lookup: impl Fn(&str) -> Option<Result<Vec<String>, String>>,
) -> Result<bool, String> {
    let &mut InitializerFields {
        constructor_fields,
        properties,
        declared: fields,
        exposes_self: base_exposes_self,
        inherited,
        bindings,
        ordinary,
        ref mut progress,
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
    let mut setter_called = false;
    for (index, statement) in initializer.body.iter().enumerate() {
        progress.record(&initialized, called_super);
        // A fully initialized receiver can run ordinary methods and conditional calls.
        // Keep receiver writes and explicit initialization under the layout checks below.
        if !exception_layout
            && (matches!(statement, ast::Stmt::If(_) | ast::Stmt::Try(_))
                || init_hooks::called_method(statement, receiver).is_some())
            && (inherited.is_empty() || called_super)
            && declared.is_subset(&initialized)
            && !ruff_python_ast::helpers::any_over_body(&initializer.body[index..], |expr| {
                matches!(expr, ast::Expr::Attribute(attr) if attr.ctx != ast::ExprContext::Load || attr.attr.as_str() == "__init__")
                    || matches!(expr, ast::Expr::Name(name) if name.ctx != ast::ExprContext::Load && name.id == receiver)
            })
        {
            let mut exposed = SelfUse(receiver, None, &initialized);
            exposed.visit_body(&initializer.body[index..]);
            return Ok(exposed.1.is_some());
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
            return Ok(!metadata_only);
        }
        if exception_layout
            && let ast::Stmt::Expr(stmt) = statement
            && let ast::Expr::Call(call) = &*stmt.value
            && let Some((_, args)) = explicit_message_initializer(module, call)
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
            && let Some(writes) = lookup(name)
        {
            let writes = writes?;
            let before = initialized.iter().copied().map(str::to_owned).collect();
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
        let mut hook_calls = Vec::new();
        if !exception_layout
            && statement.is_if_stmt()
            && local_branch(statement, receiver, &initialized, &mut hook_calls)
            && hook_calls
                .iter()
                .all(|name| matches!(lookup(name), Some(Ok(writes)) if writes.is_empty()))
        {
            for name in hook_calls {
                hooks.entry(name.to_owned()).or_default();
            }
            continue;
        }
        if !exception_layout
            && statement.is_if_stmt()
            && let Some(Some(written)) = assigned_fields(
                std::slice::from_ref(statement),
                receiver,
                &declared,
                properties,
                &mut setter_called,
                &initialized,
            )
        {
            initialized.extend(written);
            continue;
        }
        let (written_targets, value) = match statement {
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
                    if !ordinary {
                        return Err(module.error(call, "initialize subclass fields before calling a base initializer that exposes self"));
                    }
                    // The base initializer can show the instance to other code
                    // before these fields are set: each gets a presence word.
                    progress.late.extend(
                        fields
                            .iter()
                            .skip(inherited.len())
                            .filter(|f| !initialized.contains(f.name.as_str()))
                            .map(|f| f.name.clone()),
                    );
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
                && matches!(lookup(name), Some(Ok(writes)) if writes.is_empty())
            {
                hooks.entry(name.to_owned()).or_default();
            } else {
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
            if properties.contains(name) && !declared.contains(name) {
                if !declared.is_subset(&initialized) {
                    return Err(module.error(
                        target,
                        "initialize all instance fields before calling a property setter",
                    ));
                }
                setter_called = true;
                continue;
            }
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
    progress.record(&initialized, called_super);
    if !inherited.is_empty() && !called_super && !called_exception_base {
        return Err(module.error(initializer, "an explicit subclass initializer must call super().__init__ to initialize inherited fields"));
    }
    let missing = fields
        .iter()
        .filter(|field| !initialized.contains(field.name.as_str()))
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
    Ok(setter_called)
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
        // Zero-argument `super()` passes the receiver without naming it.
        if let ast::Expr::Call(call) = expression
            && call.arguments.is_empty()
            && matches!(&*call.func, ast::Expr::Name(name) if name.id == "super")
        {
            self.1 = Some(expression);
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
        if matches!(expression, ast::Expr::Name(name) if name.id == self.0) {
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
            // Neither class has a `__dict__`, so `D` cannot store `y`.
            "class C:\n    __slots__ = ('x',)\n    def __init__(self, x: int): self.x = x\nclass D(C):\n    __slots__ = ()\n    def __init__(self, x: int):\n        super().__init__(x)\n        self.y = x\n",
            "class C:\n    __slots__ = ()\nclass D(C):\n    __slots__ = ('x',)\n    def __init__(self, x: int):\n        self.x = x\n        self.y = x\n",
            // A slot that nothing assigns or annotates has no type.
            "class C:\n    __slots__ = ()\nclass D(C):\n    __slots__ = ('x', 'y')\n    def __init__(self, x: int): self.x = x\n",
        ] {
            let graph = SourceGraph::single(source).unwrap();
            assert!(Classes::collect(&graph).is_err(), "{source}");
        }
        for source in [
            // A subclass without slots has a `__dict__` and may add fields.
            "class C:\n    __slots__ = ('x',)\n    x: int\n    def __init__(self, x: int): self.x = x\nclass D(C): pass\n",
            "class C:\n    __slots__ = ('x',)\n    def __init__(self, x: int): self.x = x\nclass D(C):\n    def __init__(self, x: int):\n        super().__init__(x)\n        self.y = x\n",
            // A subclass adds its own slots to the layout of its base.
            "class C:\n    __slots__ = ()\nclass D(C):\n    __slots__ = ('x',)\n    def __init__(self, x: int): self.x = x\n",
            "class C:\n    __slots__ = ('x',)\n    def __init__(self, x: int): self.x = x\nclass D(C):\n    __slots__ = ('y',)\n    def __init__(self, x: int):\n        super().__init__(x)\n        self.y = x\n",
            // Beneath a class with a `__dict__` the slots do not close the layout.
            "class C:\n    def __init__(self, x: int): self.x = x\nclass D(C):\n    __slots__ = ('y',)\n    def __init__(self, x: int):\n        super().__init__(x)\n        self.y = x\n        self.z = x\n",
        ] {
            let graph = SourceGraph::single(source).unwrap();
            assert!(Classes::collect(&graph).is_ok(), "{source}");
        }
    }
}

/// Programs from the review of `__init__` rules. Each runs under CPython; the
/// refused ones would otherwise hand a half-built object to user code.
#[cfg(test)]
mod review_tests {
    use super::*;

    fn collects(source: &str) -> bool {
        Classes::collect(&SourceGraph::single(source).unwrap()).is_ok()
    }

    /// Under `--strict`, which keeps the straight-line `__init__` rules.
    fn collects_strictly(source: &str) -> bool {
        let mut graph = SourceGraph::single(source).unwrap();
        graph.strict = true;
        Classes::collect(&graph).is_ok()
    }

    macro_rules! fixture {
        ($name:literal) => {
            include_str!(concat!("../../../tests/fixtures/class_review/", $name))
        };
    }

    #[test]
    fn property_setters_wait_for_the_whole_layout() {
        for source in [
            fixture!("u01_setter_before_fields_literal.py"),
            fixture!("u02_setter_before_fields_params.py"),
            fixture!("u03_setter_reads_unassigned_int.py"),
            fixture!("u04_setter_in_branch.py"),
            fixture!("u05_base_setter_before_super.py"),
            fixture!("u06_getter_before_fields.py"),
        ] {
            assert!(!collects_strictly(source), "{source}");
        }
        // Otherwise the fields the setter or getter reads carry a presence word and
        // the read raises AttributeError, as it does in Python.
        for source in [
            fixture!("u01_setter_before_fields_literal.py"),
            fixture!("u02_setter_before_fields_params.py"),
            fixture!("u03_setter_reads_unassigned_int.py"),
            fixture!("u04_setter_in_branch.py"),
            fixture!("u06_getter_before_fields.py"),
        ] {
            let graph = SourceGraph::single(source).unwrap();
            let classes = Classes::collect(&graph).unwrap();
            assert!(
                classes.definitions[0]
                    .fields
                    .iter()
                    .any(|field| is_presence_field(&field.name)),
                "{source}"
            );
        }
        // A base without presence words must have run its initializer first.
        assert!(!collects(fixture!("u05_base_setter_before_super.py")));
        for source in [
            fixture!("a08_property_setter_in_branch.py"),
            fixture!("a09_inherited_property_setter_in_init.py"),
            fixture!("f06_property_becomes_field.py"),
        ] {
            assert!(collects(source), "{source}");
        }
    }

    #[test]
    fn abstract_members_may_wrap_descriptors_and_keep_bodies() {
        assert!(collects(include_str!(
            "../../../tests/fixtures/class_typing/abstract_bases.py"
        )));
    }

    /// A parameter that shadows a module function keeps its own result type.
    #[test]
    fn shadowed_callee_does_not_type_a_field() {
        assert!(collects(fixture!("r09_shadowed_callee.py")));
    }

    #[test]
    fn zero_argument_super_exposes_the_receiver() {
        let source = "class Base:\n    def compute(self) -> int:\n        return 1\nclass Child(Base):\n    def __init__(self) -> None:\n        self.first = super().compute()\n        self.second = 2\n";
        // The straight-line rules refuse it.
        assert!(!collects_strictly(source));
        // An ordinary initializer runs from the call on as a method body, so
        // neither field is proved set while a base method holds the receiver.
        let graph = SourceGraph::single(source).unwrap();
        let classes = Classes::collect(&graph).unwrap();
        let child = classes
            .definitions
            .iter()
            .find(|class| class.name == "Child")
            .unwrap();
        for field in ["first", "second"] {
            assert!(
                child
                    .fields
                    .iter()
                    .any(|candidate| candidate.name == presence_field(field)),
                "{field}"
            );
        }
    }

    /// Layouts do not mangle names, so a private name that a base also holds is
    /// refused instead of sharing its slot.
    #[test]
    fn private_names_do_not_share_a_base_slot() {
        for source in [
            fixture!("u07_private_name_shared_slot.py"),
            fixture!("u08_private_name_subclass_read.py"),
            fixture!("u09_private_name_shared_slot_params.py"),
        ] {
            assert!(!collects(source), "{source}");
        }
    }
}
