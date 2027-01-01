//! Validates generated value behavior without changing the fixed storage model.

use super::*;
use std::result::Result;

mod passive;

pub(super) use passive::validate_uses;

impl Checker<'_> {
    /// An erased record keeps its concrete descriptor and owner. Admit only
    /// closed classes with generated value operations and supported slot types.
    /// Packed value structs cannot be given observable identity through erasure.
    pub(super) fn boxed_dataclass(&self, class: usize) -> bool {
        let all = &self.classes.declarations.definitions;
        let decl = &all[class];
        let special_name = |name: &str| name.starts_with("__") && name.ends_with("__");
        decl.generated_initializer
            && decl
                .dataclass
                .is_some_and(|d| !d.value_struct && (d.slots || decl.fixed_slots) && d.eq && d.repr)
            && !decl.fields.iter().any(|f| special_name(&f.name))
            && !decl
                .static_bindings
                .keys()
                .any(|name| special_name(name) && !(decl.fixed_slots && name == "__slots__"))
            && decl.bases.is_empty()
            && !all.iter().any(|child| child.bases.contains(&class))
            && !decl.node().body().iter().any(|stmt| {
                matches!(stmt.classify(),
                ast::StmtKind::FunctionDef(f) if special_name(&f.name()))
            })
            && self.classes.fields[class]
                .iter()
                .all(|ty| self.boxable_value(*ty))
    }

    pub(super) fn object_value_supported(&self, ty: Type) -> bool {
        if self.boxable_value(ty) {
            return true;
        }
        // Only exact memory streams can enter this view. A BinaryIO may own a
        // descriptor whose final release would have observable filesystem effects.
        match ty {
            Type::Exception
            | Type::ByteArray
            | Type::BytesIO
            | Type::StringIO
            | Type::Float
            | Type::ListInt
            | Type::PlainObject
            | Type::Path
            | Type::PurePath(_)
            | Type::Enum(_)
            | Type::StrEnum(_) => true,
            Type::List(_)
            | Type::Set(_)
            | Type::Dict(_)
            | Type::Tuple(_)
            | Type::Optional(_)
            | Type::Union(_) => self
                .types
                .children(ty)
                .into_iter()
                .all(|child| self.object_value_supported(child)),
            Type::Class(class) => {
                let decl = &self.classes.declarations.definitions[class];
                // A plain instance without protocol overrides keeps its concrete
                // descriptor and identity in an erased slot. A source initializer
                // has already run. Its presence alone cannot affect later reads.
                let special = |name: &str| name.starts_with("__") && name.ends_with("__");
                self.boxed_dataclass(class)
                    || (decl.dataclass.is_none()
                        && decl.bases.is_empty()
                        && !self.classes.has_concrete_subclasses(class)
                        && decl.node().body().iter().all(|stmt| match stmt.classify() {
                            ast::StmtKind::FunctionDef(f) if special(f.name().as_str()) => {
                                f.name().as_str() == "__init__"
                                    && decl.can_instantiate()
                                    && self.classes.uses_object_equality(class)
                                    && decl.static_bindings.keys().all(|name| {
                                        !special(name) || (decl.fixed_slots && name == "__slots__")
                                    })
                                    && self.classes.fields[class]
                                        .iter()
                                        .all(|ty| self.boxable_value(*ty))
                            }
                            _ => true,
                        }))
            }
            _ => false,
        }
    }
}

/// Container comparisons in CPython preserve the identity of boxed NaNs. Bare
/// native floats intentionally have no such identity, so generated equality may
/// compare them directly but cannot silently introduce value-only container
/// equality. A record boundary preserves identity and is validated independently.
fn has_container_float(ty: Type, inside: bool, types: &Types) -> bool {
    match ty {
        Type::Float => inside,
        Type::Optional(_) => has_container_float(types.payload(ty).unwrap(), inside, types),
        Type::ListInt
        | Type::List(_)
        | Type::Dict(_)
        | Type::Set(_)
        | Type::Tuple(_)
        | Type::VarTuple(_) => types
            .children(ty)
            .into_iter()
            .any(|child| has_container_float(child, true, types)),
        _ => false,
    }
}

/// Resource representations expose interpreter state absent from the native
/// subset. Excluding a field from generated repr keeps those records usable.
pub(super) fn repr_supported(ty: Type, types: &Types) -> bool {
    match ty {
        Type::Context | Type::ContextMissing | Type::ContextVar(_) | Type::ContextToken(_) => true,
        Type::ModuleSpec(id) => {
            // A loader's custom __repr__ must run rather than being replaced by its storage.
            fn loader(ty: Type, types: &Types) -> bool {
                match ty {
                    Type::None
                    | Type::Bool
                    | Type::Int
                    | Type::Float
                    | Type::Str
                    | Type::StrLiteral(_)
                    | Type::Bytes
                    | Type::ListInt => true,
                    Type::List(_)
                    | Type::Tuple(_)
                    | Type::Set(_)
                    | Type::Dict(_)
                    | Type::Optional(_) => {
                        types.children(ty).into_iter().all(|ty| loader(ty, types))
                    }
                    _ => false,
                }
            }
            loader(types.module_spec_fields(id)[1], types)
        }
        Type::SysImplementation => true,
        Type::Exception
        | Type::ExceptionClass
        | Type::ExceptionTraceback
        | Type::CmpKey(..)
        | Type::NamedException(_)
        | Type::StringKeys
        | Type::ImportException
        | Type::TimeoutExpired
        | Type::EventLoop
        | Type::Coroutine(_)
        | Type::Task(_)
        | Type::TaskGroup
        | Type::NullContext(_)
        | Type::GeneratorContext
        | Type::YieldingContext { .. }
        | Type::ExitStack
        | Type::DirectoryContext(_)
        | Type::Semaphore
        | Type::Popen(..)
        | Type::ActivePopen
        | Type::AsyncProcess(_)
        | Type::NativeModule
        | Type::ModuleNamespace
        | Type::LogFormatter
        | Type::LogRecord
        | Type::Logger
        | Type::LogManager
        | Type::TimedFileHandler
        | Type::ProcessSelectorClass
        | Type::ClockTime
        | Type::CodecInfo
        | Type::Poll
        | Type::Socket
        | Type::SqliteConnection
        | Type::CodecWriterClass
        | Type::CodecWriter
        | Type::TextOutput
        | Type::JsonDecoder
        | Type::JsonEncoder
        | Type::CsvReader(_)
        | Type::CsvWriter
        | Type::BinaryStruct(_)
        | Type::ObjectValue
        | Type::RedirectStdout { .. }
        | Type::TextIO
        | Type::StringIO
        | Type::HandlerLock
        | Type::BytesIO
        | Type::BinaryIO
        | Type::Iterator
        | Type::Range
        | Type::FunctionValue
        | Type::Callable(_) => false,
        Type::Class(_) => true,
        _ => types
            .children(ty)
            .into_iter()
            .all(|child| repr_supported(child, types)),
    }
}

/// Rejects only generated operations whose supported field representations cannot
/// retain Python semantics; ignored fields and disabled operations remain valid.
/// An unused generated repr does not constrain a closed entry. Check its full
/// field tree on each operation that can actually format the value.
pub(super) fn can_format(ty: Type, types: &Types, classes: &ClassInfo) -> bool {
    check_format(ty, types, classes, &mut HashSet::new(), false)
}

/// The dispatch branch already proved the exact outer record layout.
pub(super) fn can_format_concrete(ty: Type, types: &Types, classes: &ClassInfo) -> bool {
    check_format(ty, types, classes, &mut HashSet::new(), true)
}

fn check_format(
    ty: Type,
    types: &Types,
    classes: &ClassInfo,
    seen: &mut HashSet<usize>,
    exact: bool,
) -> bool {
    if let Type::Class(id) = ty {
        if !exact && classes.has_concrete_subclasses(id) {
            return classes
                .declarations
                .concrete_layouts(id)
                .all(|class| check_format(Type::Class(class), types, classes, seen, true));
        }
        if classes.has_repr_override(id) {
            // The descriptor walk borrows contents and cannot run a mutating callback.
            return false;
        }
        if !seen.insert(id) {
            return true;
        }
        let class = &classes.declarations.definitions[id];
        return class.dataclass.is_none_or(|d| !d.repr)
            || class
                .fields
                .iter()
                .zip(&classes.fields[id])
                .all(|(field, &ty)| !field.repr || check_format(ty, types, classes, seen, false));
    }
    // Context variables can hold the supported boxed scalar or tuple defaults.
    if types.context_value(ty) == Some(Type::ObjectValue) {
        return true;
    }
    if matches!(ty, Type::ModuleSpec(_)) {
        return repr_supported(ty, types);
    }
    repr_supported(ty, types)
        && types
            .children(ty)
            .into_iter()
            .all(|ty| check_format(ty, types, classes, seen, false))
}

/// Rejects only generated operations whose supported field representations cannot
/// retain Python semantics; ignored fields and disabled operations remain valid.
pub(super) fn validate(
    classes: &ClassInfo,
    graph: &SourceGraph,
    types: &Types,
) -> Result<Vec<(usize, usize)>, String> {
    let mut deferred = Vec::new();
    for (class, declaration) in classes.declarations.definitions.iter().enumerate() {
        let Some(options) = &declaration.dataclass else {
            continue;
        };
        if let Some(method) = declaration.custom_eq.as_ref().map(|method| method.node())
            && !field_equality(classes, graph, types, class, method)
        {
            return Err(graph.modules[declaration.definition.module].error(
                &method,
                "unsupported __eq__ on a fixed-layout class: expected generated dataclass equality",
            ));
        }
        for (index, (field, &ty)) in declaration
            .fields
            .iter()
            .zip(&classes.fields[class])
            .enumerate()
        {
            let module = &graph.modules[field.module];
            if options.eq && field.compare && types.contains_module_spec(ty) {
                return Err(module.error(
                    &field.ty,
                    "generated equality for ModuleSpec requires dynamic attribute protocol support",
                ));
            }
            if options.eq && field.compare && has_container_float(ty, false, types) {
                if graph.reachable_only()
                    && !options.value_struct
                    && declaration.custom_eq.is_none()
                    && declaration.bases.is_empty()
                    && !classes.has_concrete_subclasses(class)
                    && !classes
                        .declarations
                        .exceptions
                        .contains_key(&declaration.definition)
                {
                    deferred.push((class, index));
                } else {
                    return Err(module.error(&field.ty, passive::FLOAT_EQUALITY));
                }
            }
            if options.eq && field.compare && contains_opaque(ty, types) {
                return Err(module.error(
                    &field.ty,
                    "generated dataclass equality cannot compare opaque standard-library objects; use field(compare=False) or dataclass(eq=False)",
                ));
            }
            if (!graph.reachable_only()
                || classes
                    .declarations
                    .exceptions
                    .contains_key(&declaration.definition))
                && options.repr
                && field.repr
                && !repr_supported(ty, types)
            {
                return Err(module.error(
                    &field.ty,
                    "generated dataclass repr does not support resource or callable fields; use field(repr=False) or dataclass(repr=False)",
                ));
            }
        }
    }
    Ok(deferred)
}

/// A sealed dataclass can spell out the generated comparison. Require the same
/// type guard, short-circuit order and reflexive fields.
fn field_equality(
    classes: &ClassInfo,
    graph: &SourceGraph,
    types: &Types,
    class: usize,
    method: ast::StmtFunctionDef<'_>,
) -> bool {
    let decl = &classes.declarations.definitions[class];
    let Some([left, right]) = imre_ast::positional_or_keyword(method.parameters()).as_array()
    else {
        return false;
    };
    let Some([ast::StmtKind::If(guard), ast::StmtKind::Return(ret)]) = method
        .body()
        .as_array()
        .map(|nodes| nodes.map(|node| node.classify()))
    else {
        return false;
    };
    let (lhs, rhs) = (left.name().as_str(), right.name().as_str());
    if !decl.generated_initializer
        || !decl.bases.is_empty()
        || classes.has_concrete_subclasses(class)
        || method.is_async()
        || !method.decorator_list().is_empty()
        || method.parameters().len() != 2
        || left.default().is_some()
        || right.default().is_some()
        || !equality_guard(graph, decl, guard, rhs)
    {
        return false;
    }
    let tests = match ret.value() {
        items0
            if let Some(ast::ExprKind::BoolOp(op)) = items0.map(|node| node.classify())
                && op.op() == ast::BoolOp::And =>
        {
            imre_ast::ExpressionSequence::Multiple(op.values())
        }
        Some(test) => imre_ast::ExpressionSequence::Single(test),
        None => return false,
    };
    let mut tests = tests.iter();
    for (field, &ty) in decl.fields.iter().zip(&classes.fields[class]) {
        if field.compare
            && (field.weak_proxy
                || !reflexive(types.payload(ty).unwrap_or(ty), classes)
                || !tests
                    .next()
                    .is_some_and(|test| compares_field(test, &field.name, lhs, rhs)))
        {
            return false;
        }
    }
    tests.next().is_none()
}

/// if not isinstance(other, ThisClass): return NotImplemented
fn equality_guard(
    graph: &SourceGraph,
    decl: &crate::classes::Class,
    guard: ast::StmtIf<'_>,
    other: &str,
) -> bool {
    let Some([ast::StmtKind::Return(ret)]) = guard
        .body()
        .as_array()
        .map(|nodes| nodes.map(|node| node.classify()))
    else {
        return false;
    };
    let ast::ExprKind::UnaryOp(test) = guard.test().classify() else {
        return false;
    };
    let ast::ExprKind::Call(check) = test.operand().classify() else {
        return false;
    };
    let Some([ast::ExprKind::Name(arg), target @ ast::ExprKind::Name(name)]) = check
        .arguments()
        .args()
        .as_array()
        .map(|nodes| nodes.map(|node| node.classify()))
    else {
        return false;
    };
    let class = decl.definition;
    guard.elif_else_clauses().is_empty()
        && test.op() == ast::UnaryOp::Not
        && graph.reads_builtin(class.module, check.func(), "isinstance")
        && check.arguments().keywords().is_empty()
        && arg.id() == other
        && name.id() == decl.node().name().as_str()
        && !name.id().starts_with("__")
        && graph.resolve(class.module, target.view()) == Some(Binding::Definition(class))
        && ret
            .value()
            .is_some_and(|v| graph.reads_builtin(class.module, v, "NotImplemented"))
}

fn compares_field(test: ast::Expr<'_>, field: &str, lhs: &str, rhs: &str) -> bool {
    let ast::ExprKind::Compare(cmp) = test.classify() else {
        return false;
    };
    let member = |expr: ast::Expr<'_>, receiver: &str| {
        matches!(expr.classify(),
        ast::ExprKind::Attribute(attr) if attr.attr().as_str() == field
            && attr.value().as_name_expr().is_some_and(|n| n.id() == receiver))
    };
    matches!(cmp.ops().as_array(), Some([ast::CmpOp::Eq]))
        && matches!(cmp.operands().as_array(), Some([a,b]) if member(a,lhs) && member(b,rhs))
}

/// Generated equality short-circuits on identity. A scalar NaN would change
/// the answer for self == self. Nested generated records already have their
/// own identity shortcut and their field comparisons are validated separately.
fn reflexive(ty: Type, classes: &ClassInfo) -> bool {
    match ty {
        Type::None | Type::Str | Type::Bytes | Type::Int | Type::Bool => true,
        Type::Class(id) => {
            let nested = &classes.declarations.definitions[id];
            nested.dataclass.is_some_and(|d| d.eq && !d.value_struct)
                && nested.generated_initializer
                && nested.bases.is_empty()
                && !classes.has_concrete_subclasses(id)
        }
        _ => false,
    }
}

// Match instances retain their identity through both object handles
// and closed text/bytes unions. The object comparator accepts only the
// same handle. Patterns have value semantics and stay opaque.
fn contains_opaque(ty: Type, types: &Types) -> bool {
    matches!(
        ty,
        Type::Range
            | Type::Logger
            | Type::LogManager
            | Type::TimedFileHandler
            | Type::ProcessSelectorClass
            | Type::ClockTime
            | Type::LogFormatter
            | Type::LogRecord
            | Type::CodecInfo
            | Type::Poll
            | Type::Socket
            | Type::CodecWriterClass
            | Type::CodecWriter
            | Type::TextOutput
            | Type::Hash
            | Type::Tensor
            | Type::JsonDecoder
            | Type::JsonEncoder
            | Type::RegexBytesPattern
            | Type::RegexPattern
            | Type::StringKeys
            | Type::CsvRow
            | Type::CsvReader(_)
            | Type::CsvWriter
            | Type::BinaryStruct(_)
    ) || types
        .children(ty)
        .into_iter()
        .any(|child| contains_opaque(child, types))
}

/// Names the entry module like CPython while keeping imported class names
/// qualified; the same metadata drives generated equality and representations.
pub(super) fn metadata(classes: &ClassInfo, graph: &SourceGraph) -> Vec<ir::ClassMetadata> {
    classes
        .declarations
        .definitions
        .iter()
        .enumerate()
        .map(|(id, class)| ir::ClassMetadata {
            word_fields: false,
            late_words: if graph.policy.wraps_integers() && !graph.plain_native {
                let mut slots: Vec<_> = classes.setup_fields[id]
                    .values()
                    .filter(|field| {
                        field.value >= class.fields.len() && field.independent_integer()
                    })
                    .map(|field| field.value)
                    .collect();
                slots.sort_unstable();
                slots.into_boxed_slice()
            } else {
                Box::default()
            },
            name: class.name.clone(),
            attribute_type: classes.attribute_uses[id]
                .get()
                .map(|access| access.payload),
            tuple_type: classes.declarations.tuples.get(&id).map(|layout| layout.ty),
            plain_enum: class
                .enum_members
                .as_ref()
                .is_some_and(|members| members.plain),
            enum_object_values: class.enum_members.as_ref().is_some_and(|m| m.object_values),
            enum_qualified_repr: class
                .enum_members
                .as_ref()
                .is_some_and(|m| m.qualified_repr),
            enum_members: class
                .enum_members
                .as_ref()
                .map(|members| members.values.clone())
                .unwrap_or_default(),
            http_members: class
                .enum_members
                .as_ref()
                .map(|m| m.http_members.clone())
                .unwrap_or_default(),
            qualified_name: format!(
                "{}.{}",
                if class.definition.module == graph.entry {
                    "__main__"
                } else {
                    &graph.modules[class.definition.module].name
                },
                class.name
            ),
            frozen_initializer: (class.generated_initializer
                && class.dataclass.is_some_and(|options| options.frozen)
                && !classes.methods[id].contains_key("__post_init__")
                && !classes.has_concrete_subclasses(id))
            .then(|| classes.methods[id]["__init__"].id),
            str_method: classes.methods[id]
                .get("__str__")
                .filter(|method| !method.asynchronous)
                .map(|method| method.id),
            async_str: classes.methods[id]
                .get("__str__")
                .is_some_and(|method| method.asynchronous),
            repr_method: classes.methods[id]
                .get("__repr__")
                .filter(|method| !method.asynchronous && classes.has_repr_override(id))
                .map(|method| method.id),
            value_struct: class.dataclass.is_some_and(|options| options.value_struct),
            field_equality: class.is_uuid(graph)
                || class.dataclass.as_ref().is_some_and(|options| options.eq),
            dataclass_repr: class.dataclass.as_ref().is_some_and(|options| options.repr),
            toml_hash: class.toml_hash,
            initializer_fields: (class.generated_initializer
                && !classes.methods[id].contains_key("__post_init__"))
            .then(|| {
                let fields = class.fields.iter().enumerate();
                fields
                    .clone()
                    .filter(|(_, f)| !f.kw_only)
                    .chain(fields.filter(|(_, f)| f.kw_only))
                    .map(|(index, _)| index)
                    .collect()
            }),
            traced_slots: (0..classes.fields[id].len())
                .filter(|&slot| classes.traced.contains(&(id, slot)))
                .collect(),
            fields: class
                .fields
                .iter()
                .map(|field| ir::ClassFieldMetadata {
                    name: field.name.clone(),
                    compare: field.compare,
                    repr: field.repr,
                })
                .collect(),
        })
        .collect()
}
