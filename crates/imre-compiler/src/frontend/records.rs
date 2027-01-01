//! Resolves sealed class descriptors into ordinary functions and field accesses.

use super::*;
use crate::classes::{ContainerFactory, FieldDefault, MethodKind};
use ruff_python_ast::UnaryOp;

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(super) struct MethodContext {
    /// Bound class for cls and Self. A super() implementation can have
    /// a different lexical descriptor owner.
    pub receiver: usize,
    pub class: usize,
    pub index: usize,
}

// A direct forwarding constructor fixes the shape of the hidden tuple. Only
// specialize an isolated layout. Inherited prefixes, forwarding packs, aliases,
// reassignments and conditional initializers keep the existing object view.
impl ClassInfo<'_> {
    pub(super) fn specialize_exception_tuples(&mut self) {
        for (class, record) in self.declarations.definitions.iter().enumerate() {
            if !self
                .declarations
                .exceptions
                .contains_key(&record.definition)
                || record.positional_payload
                || record.forwarder.is_some()
                || record.dataclass.is_some()
                || !record.bases.is_empty()
                || !self.types.concrete_subclasses(class).is_empty()
            {
                continue;
            }
            let field = record.exception_argument_slot();
            if record.fields[field].name != crate::classes::EXCEPTION_ARGS_SLOT {
                continue;
            }
            if let Some(types) = self.forwarded_exception_fields(class) {
                self.fields[class][field] = self.types.tuple(types);
            }
        }
    }

    fn forwarded_exception_fields(&self, class: usize) -> Option<Vec<Type>> {
        let init = self.methods[class].get("__init__")?;
        let context = init.method?;
        let record = &self.declarations.definitions[class];
        if context.class != class || record.method_origins[context.index] != record.definition {
            return None;
        }
        let source = record.methods[context.index].node();
        let mut body = source.body().iter().filter(|stmt| {
            !matches!(
                stmt.classify(), ast::StmtKind::Expr(expr) if expr.value().is_string_literal_expr()
            )
        });
        let call = body.next()?.as_expr_stmt()?.value().as_call_expr()?;
        if body.next().is_some()
            || !crate::classes::super_init(call)
            || !call.arguments().keywords().is_empty()
            || call.arguments().args().len() < 2
        {
            return None;
        }
        call.arguments()
            .args()
            .iter()
            .map(|arg| {
                let name = arg.as_name_expr()?;
                let ty = init.params.iter().skip(1).find(|p| p.name == name.id())?.ty;
                matches!(
                    ty,
                    Type::Str | Type::Bytes | Type::Bool | Type::Int | Type::Callable(_)
                )
                .then_some(ty)
            })
            .collect()
    }
}

impl MethodContext {
    pub(super) fn kind(self, classes: &Classes) -> MethodKind {
        classes.definitions[self.class].method_kinds[self.index]
    }

    /// The class collector supplies this method's parameters and field stores together.
    pub(super) fn generated_initializer(self, classes: &Classes) -> bool {
        let class = &classes.definitions[self.class];
        class.generated_initializer && class.initializer == Some(self.index)
    }
}

/// These descriptors may be looked up as values or called explicitly.
/// A method still has to exist on the selected layout. There is no
/// implicit object state, serialization or reconstruction fallback.
fn exposed_method(name: &str) -> bool {
    !name.starts_with("__")
        || matches!(
            name,
            "__str__"
                | "__call__"
                | "__post_init__"
                | "__copy__"
                | "__fspath__"
                | "__enter__"
                | "__exit__"
                | "__getstate__"
                | "__setstate__"
                | "__replace__"
        )
}

/// Materialize the iterable without looking up list in the caller's scope.
fn starred_list(b: &mut ast::Builder, value: ast::Expr<'_>) -> syntax::ExprId {
    let range = value.range();
    let value = b.copy_node(value);
    let ctx = ast::ExprContext::Load;
    let items: syntax::ExprId = b.add(ast::build::ExprStarred { range, value, ctx }).into();
    let elts = b.list([items]);
    b.add(ast::build::ExprList { range, elts, ctx }).into()
}

struct Materialize<'a>(ast::Expr<'a>);

impl ast::Rewriter for Materialize<'_> {
    fn replace_expr(
        &mut self,
        b: &mut ast::Builder,
        expr: ast::Expr<'_>,
    ) -> Option<syntax::ExprId> {
        ast::AstNode::is_same_node(expr, self.0).then(|| starred_list(b, expr))
    }
}

/// Validate the original receiver before preparing the checked method body.
pub(super) fn executable_method<'a>(
    binding: &'a crate::classes::ClassMethod,
    context: MethodContext,
    classes: &Classes,
    graph: &SourceGraph,
    types: &Types,
) -> std::result::Result<(Declaration<'a>, bool), String> {
    let method = binding.node();
    let mut changes = None;
    if binding.name.as_str() != method.name().as_str() {
        let mut edit = FunctionEdit::new(method);
        edit.name = Some(syntax::ident(
            &mut edit.builder,
            method.name().range(),
            binding.name.as_str(),
        ));
        changes = Some(edit);
    }
    if classes.definitions[context.class].forwarder.is_some()
        && matches!(binding.name.as_str(), "__str__" | "__repr__")
        && method.returns().is_none()
    {
        let edit = changes.get_or_insert_with(|| FunctionEdit::new(method));
        edit.returns = Some(Some(syntax::load(
            &mut edit.builder,
            method.name().range(),
            "str",
        )));
    }
    let origin = classes.definitions[context.class].method_origins[context.index].module;
    let returns_iterator = !contexts::decorated(method, graph, origin)
        && matches!(method.returns().map(|e|e.classify()), Some(ast::ExprKind::Subscript(annotation))
            if graph.resolve_type(origin, annotation.value()) == Some(Binding::Intrinsic(Intrinsic::Iterator)));
    // Python calls an ordinary iterator method immediately. Only a
    // generator function defers its body until the first pull.
    // Ordinary bound methods can use the same suspended frame as a
    // standalone generator. Keep the existing iterator protocol and
    // terminal delegation for containers with immediate consumers.
    let delegated = returns_iterator
        && imre_ast::code_flags::is_generator(method.body())
        && !native_generators::resumable_method(method, context.kind(classes));
    if delegated {
        let Some(ast::StmtKind::Expr(stmt)) = method.body().last().map(|s| s.classify()) else {
            return Err(graph.modules[origin]
                .error(&method, "a record iterator requires a final yield from"));
        };
        let ast::ExprKind::YieldFrom(yielded) = stmt.value().classify() else {
            return Err(
                graph.modules[origin].error(&stmt, "a record iterator requires a final yield from")
            );
        };
        let prelude = method.body().slice(..method.body().len() - 1);
        if early_generator_exit(prelude) {
            return Err(
                graph.modules[origin].error(&stmt, "only one terminal yield from is supported")
            );
        }
        let range = stmt.range();
        let value = yielded.value();
        let edit = changes.get_or_insert_with(|| FunctionEdit::new(method));
        let b = &mut edit.builder;
        // A local freshly accumulated mapping owns its items until the pull is
        // complete. Materialize that private view at first next, in source order.
        let value = if let ast::ExprKind::Call(call) = value.classify()
            && let ast::ExprKind::Attribute(method) = call.func().classify()
            && method.attr().as_str() == "items"
        {
            if !private_items(prelude, method.value(), graph, origin) {
                return Err(graph.modules[origin].error(
                    &stmt,
                    "yield from a mapping's items requires a fresh, unaliased local mapping",
                ));
            }
            starred_list(b, value)
        } else {
            b.copy_node(value)
        };
        let ret: syntax::StmtId = b
            .add(ast::build::StmtReturn {
                range,
                value: Some(value),
            })
            .into();
        let mut body: Vec<_> = prelude.iter().map(|s| b.copy_node(s)).collect();
        body.push(ret);
        edit.body = Some(b.list(body));
    } else if !returns_iterator && binding.name.as_str() == "__iter__" {
        // A record can return a fixed iterator, including itself. The body is still checked
        // against its declaration and called on each acquisition.
        let record = method.returns().is_some_and(|annotation| {
            matches!(
                annotation_in_class(annotation, graph, origin, classes, types, Some(context.class)),
                Ok(Type::Class(id)) if classes.definitions[id].methods.iter()
                    .any(|m| m.name.as_str() == "__next__")
            )
        });
        if !record
            || method.is_async()
            || !method.decorator_list().is_empty()
            || imre_ast::code_flags::is_generator(method.body())
        {
            return Err(graph.modules[origin].error(
                &method,
                "__iter__ requires an Iterator[T] annotation or a fixed iterator class",
            ));
        }
    }
    if context.kind(classes) == MethodKind::Class {
        let receiver = method.parameters().iter_non_variadic().next().unwrap();
        let module = classes.definitions[context.class].method_origins[context.index].module;
        let source = &graph.modules[module].source;
        if receiver.default().is_some() {
            return Err(diagnostic_message(
                source,
                &receiver,
                "a class receiver cannot have a default",
            ));
        }
        if let Some(annotation) = receiver.annotation() {
            class_receiver_annotation(
                annotation,
                context.class,
                module,
                classes,
                graph,
                types,
                source,
            )?;
        }
    }
    Ok((
        changes.map_or(Declaration::Parsed(method), FunctionEdit::finish),
        delegated,
    ))
}

/// A generator's early return ends iteration and discards its value. Only a
/// single terminal delegation can use the ordinary native function return.
pub(super) fn early_generator_exit(body: ast::Suite<'_>) -> bool {
    use ruff_python_ast::visitor::{Visitor, walk_expr, walk_stmt};
    #[derive(Default)]
    struct Exits(bool);
    impl<'ast> Visitor<'ast> for Exits {
        fn visit_stmt(&mut self, stmt: ast::Stmt<'ast>) {
            match stmt.classify() {
                ast::StmtKind::Return(_) => self.0 = true,
                ast::StmtKind::FunctionDef(_) | ast::StmtKind::ClassDef(_) => {}
                _ => walk_stmt(self, stmt.classify()),
            }
        }
        fn visit_expr(&mut self, expr: ast::Expr<'ast>) {
            match expr.classify() {
                ast::ExprKind::Yield(_) | ast::ExprKind::YieldFrom(_) => self.0 = true,
                ast::ExprKind::Lambda(_) => {}
                _ => walk_expr(self, expr.classify()),
            }
        }
    }
    let mut exits = Exits::default();
    exits.visit_body(body);
    exits.0
}

/// Snapshotting a local items view at the first pull preserves later pulls
/// only if user code cannot mutate the mapping while the generator is paused.
fn private_items(
    body: ast::Suite<'_>,
    receiver: ast::Expr<'_>,
    graph: &SourceGraph,
    module: usize,
) -> bool {
    use ruff_python_ast::visitor::{Visitor, walk_expr};
    let ast::ExprKind::Name(name) = receiver.classify() else {
        return false;
    };
    let Some(created) = body.iter().rposition(|stmt| {
        let ast::StmtKind::Assign(assign) = stmt.classify() else { return false };
        matches!(assign.targets().as_array().map(|nodes|nodes.map(|node|node.classify())), Some([ast::ExprKind::Name(target)]) if target.id() == name.id())
            && (matches!(assign.value().classify(), ast::ExprKind::Dict(_))
                || matches!(assign.value().classify(), ast::ExprKind::Call(call) if call.arguments().is_empty()
                    && graph.resolve(module, call.func()) == Some(Binding::Intrinsic(Intrinsic::Counter))))
    }) else { return false };
    struct Uses<'a> {
        name: &'a str,
        escapes: bool,
    }
    impl<'ast> Visitor<'ast> for Uses<'_> {
        fn visit_expr(&mut self, value: ast::Expr<'ast>) {
            let owner = |value: ast::Expr<'_>| matches!(value.classify(), ast::ExprKind::Name(n) if n.id() == self.name);
            match value.classify() {
                ast::ExprKind::Subscript(sub) if owner(sub.value()) => self.visit_expr(sub.slice()),
                ast::ExprKind::Call(call) if matches!(call.func().classify(), ast::ExprKind::Attribute(a) if a.attr().as_str() == "update" && owner(a.value())) =>
                {
                    self.visit_arguments(call.arguments());
                }
                _ if owner(value) => self.escapes = true,
                _ => walk_expr(self, value.classify()),
            }
        }
    }
    let mut uses = Uses {
        name: name.id(),
        escapes: false,
    };
    uses.visit_body(body.slice(created + 1..));
    !uses.escapes
}

/// Class receivers use a compile-time type object, including quoted annotations.
fn class_receiver_annotation(
    expression: ast::Expr<'_>,
    class: usize,
    module: usize,
    classes: &Classes,
    graph: &SourceGraph,
    types: &Types,
    source: &str,
) -> std::result::Result<(), String> {
    if let ast::ExprKind::StringLiteral(value) = expression.classify() {
        check_string(value, source)?;
        let contents = value.value().to_str();
        let parsed = ruff_python_parser::parse_expression(contents).map_err(|_| {
            diagnostic_message(
                source,
                &expression,
                "invalid quoted class receiver annotation",
            )
        })?;
        return class_receiver_annotation(
            parsed.expr(),
            class,
            module,
            classes,
            graph,
            types,
            contents,
        )
        .map_err(|message| diagnostic_message(source, &expression, &message));
    }
    if let ast::ExprKind::Subscript(annotation) = expression.classify()
        && matches!(annotation.value().classify(), ast::ExprKind::Name(name) if name.id() == "type")
        && annotation_at(
            annotation.slice(),
            graph,
            module,
            classes,
            types,
            source,
            Some(class),
        )? == classes.instance(class)
    {
        Ok(())
    } else {
        Err(diagnostic_message(
            source,
            &expression,
            "cls must be annotated as type[Self] or type[its class]",
        ))
    }
}

/// Class defaults are checked even when an explicit initializer hides them.
/// Nullable container fields use the same concrete factory and pointer promotion.
pub(super) fn field_default(
    field: &crate::classes::Field,
    ty: Type,
    types: &Types,
    source: &str,
) -> std::result::Result<Option<Expr>, String> {
    let Some(default) = &field.default else {
        return Ok(None);
    };
    let factory = match default {
        FieldDefault::Scalar(value) => {
            return calls::scalar_default(value.node(), ty, types, source).map(Some);
        }
        // The factory's initializer must be known before its native call is bound.
        FieldDefault::Record { .. } => return Ok(None),
        FieldDefault::Factory(factory) => factory,
    };
    let concrete = types.payload(ty).unwrap_or(ty);
    let kind = match factory {
        ContainerFactory::Counter if types.is_counter(concrete) => {
            ExprKind::Builtin(Builtin::CounterNew, Vec::new())
        }
        ContainerFactory::List if types.element(concrete).is_some() => ExprKind::List(Vec::new()),
        ContainerFactory::Dict if concrete == documents::MAP => {
            ExprKind::Builtin(Builtin::Document(ir::DocumentOp::EmptyMap), Vec::new())
        }
        ContainerFactory::Dict if concrete == Type::JsonObject => {
            ExprKind::Builtin(Builtin::JsonEmptyObject, Vec::new())
        }
        ContainerFactory::Dict
            if types.mapping(concrete).is_some()
                && !types.is_default_sequence_dict(concrete)
                && !types.is_counter(concrete) =>
        {
            ExprKind::Dict(Vec::new())
        }
        ContainerFactory::Set if types.set_element(concrete).is_some() => ExprKind::Set {
            element: types.set_element(concrete).unwrap(),
            values: Vec::new(),
        },
        _ => {
            return Err(diagnostic_message(
                source,
                &field.ty,
                "a default factory must match its exact list, dict, set, or Counter field type",
            ));
        }
    };
    let value = Expr { ty: concrete, kind };
    Ok(Some(if concrete == ty {
        value
    } else {
        Expr {
            ty,
            kind: ExprKind::Present(Box::new(value)),
        }
    }))
}

#[derive(Eq, PartialEq, Hash)]
pub(super) struct RecordFactory {
    pub class: usize,
    reads: Vec<DefinitionId>,
}

/// A plain, zero-argument constructor can share the existing nested
/// record thunk when filling its fields is the only observable work.
/// Keep the real call so every omission allocates fresh containers
/// and reads the current class data. No instance is cached or copied.
fn plain_factory(graph: &SourceGraph, class: &crate::classes::Class) -> bool {
    use crate::classes::ClassValue;
    let Some(index) = class.initializer else {
        return false;
    };
    let init = &class.methods[index];
    let Some(receiver) = init.node().parameters().iter_non_variadic().next() else {
        return false;
    };
    if class.dataclass.is_some()
        || !class.can_instantiate()
        || class
            .node()
            .arguments()
            .as_ref()
            .is_some_and(|a| !a.is_empty())
        || !class.node().decorator_list().is_empty()
        || class.node().type_params().is_some()
        || class.attribute_delegate.is_some()
        || class.init_exposes_self
        || !class.pending_slots.is_empty()
        || class.method_origins[index] != class.definition
        || class.method_kinds[index] != MethodKind::Instance
        || init.node().is_async()
        || !init.node().decorator_list().is_empty()
        || init.node().parameters().len() != 1
        || init
            .node()
            .parameters()
            .iter_positionals()
            .take_while(|p| p.is_positional_only())
            .count()
            + init
                .node()
                .parameters()
                .iter_positional_or_keyword()
                .count()
            != 1
        || receiver.default().is_some()
        || class.concrete_methods.contains("__new__")
        || class.concrete_methods.contains("__setattr__")
        || class.concrete_methods.contains("__del__")
    {
        return false;
    }
    let receiver = receiver.name().as_str();
    let scalar = |e: ast::Expr<'_>| {
        matches!(
            e.classify(),
            ast::ExprKind::BooleanLiteral(_)
                | ast::ExprKind::NoneLiteral(_)
                | ast::ExprKind::StringLiteral(_)
                | ast::ExprKind::BytesLiteral(_)
                | ast::ExprKind::NumberLiteral(_)
        )
    };
    let simple = |value: ast::Expr<'_>| match value.classify() {
        ast::ExprKind::List(items) => items.elts().is_empty(),
        ast::ExprKind::Dict(items) => items.items().is_empty(),
        ast::ExprKind::Attribute(attr)
            if matches!(attr.value().classify(), ast::ExprKind::Name(n)
            if n.id() != receiver && graph.resolve(class.definition.module, attr.value())
                == Some(Binding::Definition(class.definition))) =>
        {
            match class.static_bindings.get(attr.attr().as_str()) {
                Some(ClassValue::Runtime { owner, ordinal }) if *owner == class.definition => {
                    matches!(class.node().body().get(*ordinal).map(|node|node.classify()), Some(ast::StmtKind::Assign(a))
                        if scalar(a.value()))
                }
                Some(ClassValue::String(_)) => true,
                _ => false,
            }
        }
        v => scalar(v.view()),
    };
    let mut remaining: HashSet<_> = class.fields.iter().map(|f| f.name.as_str()).collect();
    for stmt in init.node().body() {
        if matches!(stmt.classify(), ast::StmtKind::Pass(_))
            || matches!(stmt.classify(), ast::StmtKind::Expr(e) if e.value().is_string_literal_expr())
        {
            continue;
        }
        let Some((target, value)) = crate::classes::initializer_slot(init.node(), stmt) else {
            return false;
        };
        let Some(field) = crate::classes::receiver_field(target, receiver) else {
            return false;
        };
        if !remaining.remove(field) || !simple(value) {
            return false;
        }
    }
    remaining.is_empty()
}

/// Share a factory across fields with the same constructor and lookup dependencies.
/// Calling it for each missing argument preserves a fresh nested record and its
/// fresh container defaults without expanding a tree of constructors in the IR.
pub(super) fn record_factories(
    classes: &mut ClassInfo,
    definitions: &mut [FunctionDefinition<'_>],
    owners: &mut Vec<DefinitionId>,
    inference: &inference::Inference,
    graph: &SourceGraph,
    types: &Types,
) -> std::result::Result<Vec<RecordFactory>, String> {
    let mut thunks = indexmap::IndexMap::new();
    for (class, record) in classes.declarations.definitions.iter().enumerate() {
        for (index, field) in record.fields.iter().enumerate() {
            let Some(FieldDefault::Record { target, ref lambda }) = field.default else {
                continue;
            };
            let id = classes.declarations.ids[&target];
            let declared = &classes.declarations.definitions[id];
            let concrete = Type::Class(id);
            let ty = classes.fields[class][index];
            if types.payload(ty).unwrap_or(ty) != concrete
                || !(declared.generated_initializer || plain_factory(graph, declared))
                || !declared.abstract_methods.is_empty()
                || classes.methods[id].contains_key("__post_init__")
            {
                return Err(graph.modules[field.module].error(&field.ty,
                    "default_factory requires the exact concrete field class with a supported side-effect-free initializer"));
            }
            if !record.generated_initializer {
                continue;
            }
            // Direct factories capture the constructor at class definition.
            // Lambdas look up its name whenever a missing field is filled.
            let mut reads = HashSet::new();
            if let Some(lambda) = lambda {
                graph
                    .source_reads(field.module, &HashSet::new(), &mut reads)
                    .visit_expr(lambda.node().body().classify().view());
                // The helper already calls the target's initializer.
                reads.remove(&target);
            }
            let mut reads: Vec<_> = reads.into_iter().collect();
            reads.sort_unstable_by_key(|d| (d.module, d.statement));
            let factory = RecordFactory { class: id, reads };
            let function = *thunks.entry(factory).or_insert_with(|| {
                let function = inference.register(Vec::new(), Some(concrete), Vec::new());
                owners.push(target);
                function
            });
            let value = Expr {
                ty: concrete,
                kind: ExprKind::Call(function, ir::CallArgs::positional(Vec::new())),
            };
            let value = if ty == concrete {
                value
            } else {
                Expr {
                    ty,
                    kind: ExprKind::Present(Box::new(value)),
                }
            };
            let signature = classes.methods[class].get_mut("__init__").unwrap();
            let index = signature
                .params
                .iter()
                .position(|param| param.name == field.name)
                .unwrap();
            signature.params[index].default = Some(value.clone());
            definitions[signature.id].2.params[index].default = Some(value);
        }
    }
    Ok(thunks.into_keys().collect())
}

pub(super) fn class_object(graph: &SourceGraph, definition: &crate::classes::Class) -> Expr {
    let module = if definition.definition.module == graph.entry {
        "__main__"
    } else {
        &graph.modules[definition.definition.module].name
    };
    annotations::class_value(&format!("{module}.{}", definition.name))
}

/// Diagnostics and descriptor binding for a named lookup on a saved
/// receiver. The original expression supplies a site, never a second read.
pub(super) fn member_site(at: ast::Expr<'_>, name: &str) -> ast::Tree<ast::kind::ExprAttribute> {
    let mut b = ast::Builder::for_rewrite();
    let value = b.copy_node(at);
    let site = syntax::member(&mut b, at.range(), value, name);
    b.finish_tree(site)
}

impl Checker<'_> {
    /// For an ordinary source record the built-in __class__ descriptor
    /// returns its concrete type, even through an inherited method.
    /// Keep provider types on their own descriptor paths and never
    /// bypass a user-defined lookup hook or class binding.
    pub(super) fn instance_class(
        &mut self,
        base: usize,
        receiver: Expr,
        at: ast::ExprAttribute<'_>,
    ) -> Result<Expr, String> {
        self.dispatch_record(base, receiver, &at, |checker, class, _| {
            let record = &checker.classes.declarations.definitions[class];
            let module = &checker.graph.modules[record.definition.module];
            if !module.is_python_source()
                || checker.types.is_value_struct(Type::Class(class))
                || ["__class__", "__getattribute__"].iter().any(|&name| {
                    record.concrete_methods.contains(name)
                        || record.abstract_methods.contains(name)
                        || record.fields.iter().any(|f| f.name == name)
                })
                || [
                    "__class__",
                    "__qualname__",
                    "__module__",
                    "__getattribute__",
                ]
                .iter()
                .any(|&name| record.static_bindings.contains_key(name))
            {
                return Err(error(
                    checker.source,
                    &at,
                    "class lookup requires the original class descriptor",
                ));
            }
            Ok(checker.record_class_object(class))
        })
    }

    /// An exact scalar needs no class object for its metadata. Preserve
    /// evaluation of the receiver and dispatch only when its tag varies.
    /// Source classes must still pass the ordinary descriptor checks.
    pub(super) fn instance_class_metadata(
        &mut self,
        receiver: Expr,
        owner: ast::ExprAttribute<'_>,
        attribute: ast::ExprAttribute<'_>,
    ) -> Result<Option<Expr>, String> {
        let member = attribute.attr().as_str();
        if matches!(receiver.ty, Type::PythonAst(_)) && member == "__name__" {
            return Ok(Some(python_ast::class_name(receiver)));
        }
        if self.types.is_line_stream(receiver.ty) {
            return Ok(Some(
                self.stream_class_text(receiver, member == "__module__"),
            ));
        }
        if let Type::Class(base) = receiver.ty {
            if self.unittest_case(base) {
                return self.testcase_class_text(receiver, attribute);
            }
            let value = self.instance_class(base, receiver, owner)?;
            return Ok(Some(Self::class_name_part(value, attribute)));
        }
        if let Some(value) =
            self.map_protocol_arms(&receiver, &attribute, "class metadata", |cx, arm| {
                cx.instance_class_metadata(arm, owner, attribute)?
                    .ok_or_else(|| {
                        cx.unsupported_builtin("class metadata for this union member", &attribute)
                    })
            })?
        {
            return Ok(Some(value));
        }
        let name = match receiver.ty {
            Type::StrLiteral(_) => "str",
            Type::IntLiteral(_) => "int",
            Type::None => "NoneType",
            Type::ByteArray => "bytearray",
            Type::PlainObject => "object",
            _ => {
                let Some(name) = receiver.ty.builtin_scalar_name() else {
                    return Ok(None);
                };
                name
            }
        };
        Ok(Some(Expr {
            ty: Type::Str,
            kind: ExprKind::Scope {
                body: vec![Statement::Expr(receiver)],
                value: Box::new(unpacking::string(if member == "__module__" {
                    "builtins"
                } else {
                    name
                })),
                clear: vec![],
            },
        }))
    }

    pub(super) fn class_name_part(receiver: Expr, attribute: ast::ExprAttribute<'_>) -> Expr {
        Expr {
            ty: Type::Str,
            kind: ExprKind::Builtin(
                Builtin::ClassNamePart {
                    module: attribute.attr().as_str() == "__module__",
                },
                vec![receiver],
            ),
        }
    }

    /// Lower the zero-argument call shared by fields that construct this record.
    pub(super) fn record_factory_body(
        mut self,
        factory: RecordFactory,
    ) -> Result<comprehensions::Helper, String> {
        let RecordFactory { class, reads } = factory;
        let name = &self.classes.declarations.definitions[class].node().name();
        let range = name.range();
        let returns = Type::Class(class);
        let mut builder = ast::Builder::for_rewrite();
        let callee = syntax::load(&mut builder, range, name.as_str());
        let call = syntax::call(&mut builder, range, callee, range, [], []);
        let ret: syntax::StmtId = builder
            .add(ast::build::StmtReturn {
                range,
                value: Some(call.into()),
            })
            .into();
        let body = builder.list([ret]);
        let module = builder.add(ast::build::ModModule { range, body });
        let source = builder.finish_tree(module);
        self.returns = returns;
        self.frame = LexicalFrame::Named("__imre_record_factory".into());
        let result = self.block(source.root().body());
        let (body, _) = self.finish_region(result)?;
        self.binding_reads.get_mut().extend(reads);
        Ok(comprehensions::Helper {
            module: self.module,
            function: ir::Function {
                params: Vec::new(),
                returns,
                locals: self.locals,
                body,
            },
            calls: self.calls,
            binding_reads: self.binding_reads.into_inner(),
            source_frame: true,
        })
    }
}

/// Mutable slots are proved present only at one expression. Immutable
/// namespace slots can stay known for the guard's entire lexical scope.
#[derive(Clone, Copy)]
pub(super) enum PresentField {
    Read((usize, usize), TextRange),
    EnumName(usize, TextRange),
    Getter {
        slot: usize,
        class: usize,
        storage: Type,
        read: TextRange,
    },
    Projection {
        owner: (usize, usize),
        receiver: Type,
        storage: Type,
        member: Type,
        read: TextRange,
    },
    Namespace((usize, usize)),
}

impl PresentField {
    pub(super) fn proves(self, slot: usize, field: usize, read: TextRange) -> bool {
        match self {
            Self::Read(owner, at) => owner == (slot, field) && at == read,
            Self::Namespace(owner) => owner == (slot, field),
            Self::Projection { .. } | Self::Getter { .. } | Self::EnumName(..) => false,
        }
    }
}

/// A truth test can execute user code. These scalar payloads have a
/// built-in test and can only be true when the optional is populated.
pub(super) fn true_scalar(types: &Types, storage: Type) -> Option<Type> {
    types.payload(storage).filter(|ty| {
        matches!(
            ty,
            Type::Str | Type::Bytes | Type::Bool | Type::Int | Type::Float
        )
    })
}

/// A successful None check or a true scalar can establish the current
/// value of a stored field. A property has no such fact.
pub(super) fn present_field(types: &Types, test: &Expr, truth: bool) -> Option<(usize, usize)> {
    if let ExprKind::Unary(UnaryOp::Not, inner) = &test.kind {
        return present_field(types, inner, !truth);
    }
    let ExprKind::Builtin(op, args) = &test.kind else {
        return None;
    };
    let [value] = args.as_slice() else {
        return None;
    };
    match op {
        Builtin::IsNone if !truth => {}
        Builtin::Bool if truth => {
            true_scalar(types, value.ty)?;
        }
        _ => return None,
    }
    let ExprKind::Field(receiver, field) = &value.kind else {
        return None;
    };
    let ExprKind::Local(slot) = receiver.kind else {
        return None;
    };
    Some((slot, *field))
}

/// A final direct store of a populated optional establishes its value
/// even if the RHS ran arbitrary Python. Do not follow aliases or carry
/// the fact across any later operation. A setter lowers to a call.
fn stored_present(arm: &[Statement]) -> Option<(usize, usize)> {
    let Statement::SetField(owner, field, value) = arm.last()? else {
        return None;
    };
    let ExprKind::Local(slot) = owner.kind else {
        return None;
    };
    matches!(value.kind, ExprKind::Present(_)).then_some((slot, *field))
}

/// Join proofs from all normal predecessors of the next statement.
/// Only an empty arm can keep the proof from the original test.
pub(super) fn fallthrough_field(types: &Types, body: &[Statement]) -> Option<(usize, usize)> {
    let [.., Statement::If(test, yes, no)] = body else {
        return stored_present(body);
    };
    let exits =
        |arm: &[Statement]| matches!(arm.last(), Some(Statement::Raise(_) | Statement::Return(_)));
    let proof = |arm: &[Statement], truth| {
        if arm.is_empty() {
            present_field(types, test, truth)
        } else {
            stored_present(arm)
        }
    };
    if exits(yes) {
        proof(no, false)
    } else if exits(no) {
        proof(yes, true)
    } else {
        let field = proof(yes, true)?;
        (proof(no, false)? == field).then_some(field)
    }
}

/// The next initializer in the lexical class lineage, independent of the
/// concrete receiver used for inherited method specialization.
#[derive(Clone, Copy)]
pub(super) enum BaseInitializer {
    Object,
    Record(usize),
}

/// Check a nullable native Object handle before evaluating method arguments.
/// The runtime returns an owned receiver or raises AttributeError on None.
pub(super) fn require_object_receiver(receiver: Expr, payload: Type, name: &str) -> Expr {
    Expr {
        ty: payload,
        kind: ExprKind::Builtin(
            Builtin::RequireObjectReceiver,
            vec![receiver, unpacking::string(name)],
        ),
    }
}

impl Checker<'_> {
    /// Binding an ordinary method on a local fixed-layout receiver has
    /// no Python effects. Check every concrete target, including inherited
    /// methods. A getter, a factory or a decorated descriptor could instead
    /// mutate the guarded field before its first argument is evaluated.
    fn inert_local_method(&self, callee: ast::Expr<'_>) -> bool {
        let Some(attr) = callee.as_attribute_expr() else {
            return false;
        };
        let Some(name) = attr.value().as_name_expr() else {
            return false;
        };
        let Some(&index) = self.names.get(name.id()) else {
            return false;
        };
        // Lookup on an exact builtin has no descriptor callbacks.
        // Invoking the method may still mutate the receiver. Only the
        // first operand, before the call, can use a field fact.
        if matches!(
            self.locals[index],
            Type::ListInt | Type::List(_) | Type::Set(_) | Type::Str | Type::Bytes
        ) {
            return true;
        }
        let Type::Class(class) = self.locals[index] else {
            return false;
        };
        let member = attr.attr().as_str();
        let defs = self.classes.declarations;
        let mut targets = defs.concrete_layouts(class).peekable();
        targets.peek().is_some()
            && targets.all(|layout| {
                let record = &defs.definitions[layout];
                record.concrete_methods.contains(member)
                    && !record.static_bindings.contains_key(member)
                    && !record.fields.iter().any(|field| field.name == member)
                    && self.classes.methods[layout]
                        .get(member)
                        .and_then(|s| s.method)
                        .is_some_and(|m| m.kind(defs) == MethodKind::Instance)
                    && self
                        .classes
                        .source_method(layout, member)
                        .is_some_and(|(owner, method)| {
                            self.graph.modules[owner.module].is_python_source()
                                && !method.is_async()
                                && method.decorator_list().is_empty()
                        })
            })
    }

    /// Comparisons between an exact local string and a string literal
    /// cannot call Python or rebind a field. A short-circuit prefix of
    /// those comparisons can precede the first guarded read.
    fn inert_text_test(&self, value: ast::Expr<'_>) -> bool {
        match value.classify() {
            ast::ExprKind::Compare(test)
                if matches!(
                    test.ops().as_array(),
                    Some([ast::CmpOp::Eq | ast::CmpOp::NotEq])
                ) =>
            {
                matches!(test.operands().as_array().map(|nodes|nodes.map(|node|node.classify())), Some([ast::ExprKind::Name(name), ast::ExprKind::StringLiteral(_)])
                    if self.stored_name(name.id()).is_some_and(|slot| self.locals[slot] == Type::Str))
            }
            ast::ExprKind::BoolOp(op) => op.values().iter().all(|part| self.inert_text_test(part)),
            _ => false,
        }
    }

    /// Follow only the first eagerly evaluated operand. A later
    /// argument, property or index can run arbitrary code, including a
    /// write through a different reference to the guarded receiver.
    pub(super) fn first_field_read<'a>(
        &self,
        mut operand: ast::Expr<'a>,
    ) -> Option<ast::ExprAttribute<'a>> {
        loop {
            operand = match operand.classify() {
                ast::ExprKind::Attribute(read) if read.value().is_name_expr() => return Some(read),
                ast::ExprKind::Attribute(read) => read.value(),
                ast::ExprKind::Subscript(subscript) => subscript.value(),
                ast::ExprKind::BinOp(binary) => binary.left(),
                ast::ExprKind::BoolOp(op) => op
                    .values()
                    .iter()
                    .find(|part| !self.inert_text_test(*part))?,
                ast::ExprKind::Compare(compare) => match (compare.operands().first()?).classify() {
                    // Only a literal can be skipped. Neither its evaluation
                    // nor an earlier comparison can invoke a callback.
                    ast::ExprKind::StringLiteral(_)
                    | ast::ExprKind::BytesLiteral(_)
                    | ast::ExprKind::NumberLiteral(_)
                    | ast::ExprKind::BooleanLiteral(_)
                    | ast::ExprKind::NoneLiteral(_) => compare.operands().get(1)?,
                    first => first.view(),
                },
                ast::ExprKind::List(display) => display.elts().first()?,
                ast::ExprKind::Tuple(display) => display.elts().first()?,
                ast::ExprKind::Call(call) => {
                    if let Some((_, inner)) = self.quoted_cast(operand) {
                        inner
                    } else if call.func().is_name_expr()
                        || self.inert_local_method(call.func())
                        || (self.has_static_namespace_root(call.func())
                            && matches!(call.func().classify(),ast::ExprKind::Attribute(attr)
                                if matches!(self.resolve(attr.value()),Some(Binding::Module(_) | Binding::IntrinsicModule(_))))
                            && matches!(
                                self.resolve(call.func()),
                                Some(Binding::Definition(_) | Binding::Intrinsic(_))
                            ))
                    {
                        let first = call.arguments().args().first()?;
                        if first.is_starred_expr()
                            || call
                                .arguments()
                                .keywords()
                                .first()
                                .is_some_and(|kw| kw.start() < first.start())
                        {
                            return None;
                        }
                        first
                    } else {
                        call.func()
                    }
                }
                _ => return None,
            }
        }
    }

    pub(super) fn guard_field_read(&mut self, value: ast::Expr<'_>, field: Option<(usize, usize)>) {
        if let Some(field) = field
            && let Some(read) = self.first_field_read(value)
        {
            self.present_fields
                .push(PresentField::Read(field, read.range()));
        }
    }

    /// A direct read through a local, exact record cannot run a getter.
    /// Used only to follow guards across other such reads, never calls.
    fn plain_field(&self, expr: ast::Expr<'_>) -> Option<((usize, usize), Type)> {
        let attr = expr.as_attribute_expr()?;
        let name = attr.attr().as_str();
        let owner = self.stored_name(attr.value().as_name_expr()?.id())?;
        let Type::Class(id) = self.locals[owner] else {
            return None;
        };
        let class = &self.classes.declarations.definitions[id];
        if self.classes.has_concrete_subclasses(id)
            || self.has_property(id, name)
            || class.attribute_delegate.is_some()
            || class.concrete_methods.contains("__getattribute__")
            || self.setup_field(Type::Class(id), name).is_some()
        {
            return None;
        }
        let (field, ty) = self.declared_field(id, name)?;
        (!class.fields[field].weak_proxy).then_some(((owner, field), ty))
    }

    /// Match the precise use in a tuple display. A successful assertion of
    /// another field's presence does not change the first field. A call,
    /// descriptor or computed index anywhere in the prefix stops the proof.
    fn guarded_display(
        &self,
        mut body: ast::Suite<'_>,
        field: (usize, usize),
    ) -> Option<PresentField> {
        while let Some(((ast::StmtKind::Assert(check),), rest)) = body
            .split_first_chunk()
            .map(|([node0], tail)| ((node0.classify(),), tail))
        {
            let ast::ExprKind::Compare(test) = check.test().classify() else {
                return None;
            };
            let Some((left, ast::ExprKind::NoneLiteral(_))) = test
                .operands()
                .as_array()
                .map(|[node0, node1]| (node0, node1.classify()))
            else {
                return None;
            };
            if !matches!(test.ops().as_array(), Some([ast::CmpOp::IsNot])) {
                return None;
            }
            self.plain_field(left)?;
            body = rest;
        }
        let value = match (body.first()?).classify() {
            ast::StmtKind::Expr(stmt) => &stmt.value(),
            ast::StmtKind::Return(stmt) => &stmt.value()?,
            ast::StmtKind::Assign(stmt) => &stmt.value(),
            _ => return None,
        };
        let packed = if let ast::ExprKind::Call(call) = value.classify() {
            let method = call.func().as_attribute_expr()?;
            let (_, owner) = self.plain_field(method.value())?;
            if self.types.element(owner).is_none() || !call.arguments().keywords().is_empty() {
                return None;
            }
            call.arguments().args().first()?
        } else {
            *value
        };
        for item in packed.as_tuple_expr()?.elts() {
            if self.plain_field(item)?.0 == field {
                return Some(PresentField::Read(field, item.range()));
            }
        }
        None
    }

    /// Carry the proof into a single direct read. An assignment to one
    /// name evaluates its RHS first. A second statement could instead
    /// observe a write through an alias or a callback.
    pub(super) fn guard_immediate_field(
        &mut self,
        body: ast::Suite<'_>,
        field: Option<(usize, usize)>,
    ) {
        if let Some(proof) = field.and_then(|owner| self.guarded_display(body, owner)) {
            self.present_fields.push(proof);
        } else if let Some(value) = self.immediate_field_operand(body) {
            self.guard_field_read(value, field);
        }
    }

    pub(super) fn branch_field(
        &self,
        body: ast::Suite<'_>,
        test: &Expr,
        truth: bool,
    ) -> Option<PresentField> {
        if let Some(proof) = present_field(self.types, test, truth)
            .and_then(|owner| self.guarded_display(body, owner))
        {
            return Some(proof);
        }
        self.projected_field(test, truth, self.immediate_field_operand(body)?)
    }

    fn immediate_field_operand<'a>(&self, body: ast::Suite<'a>) -> Option<ast::Expr<'a>> {
        match body.first() {
            Some(stmt) if let ast::StmtKind::Expr(value) = stmt.classify() => Some(value.value()),
            items0 if let Some(ast::StmtKind::Return(ret)) = items0.map(|node| node.classify()) => {
                ret.value()
            }
            items0
                if let Some(ast::StmtKind::For(loop_)) = items0.map(|node| node.classify())
                    && !loop_.is_async() =>
            {
                Some(loop_.iter())
            }
            items0
                if let Some(ast::StmtKind::Assign(store)) = items0.map(|node| node.classify())
                    && matches!(
                        store
                            .targets()
                            .as_array()
                            .map(|nodes| nodes.map(|node| node.classify())),
                        Some([ast::ExprKind::Name(_)])
                    ) =>
            {
                Some(store.value())
            }
            items0
                if let Some(ast::StmtKind::AnnAssign(store)) =
                    items0.map(|node| node.classify())
                    && !self.module_scope
                    && store.target().is_name_expr() =>
            {
                store.value()
            }
            // Only a statically resolved builtin sees this fact. No
            // part of a nested branch inherits a reusable field fact.
            items0 if let Some(ast::StmtKind::If(branch)) = items0.map(|node| node.classify()) => {
                let test = match branch.test().classify() {
                    ast::ExprKind::UnaryOp(op) if op.op() == ast::UnaryOp::Not => op.operand(),
                    other => other.view(),
                };
                Some(test)
            }
            _ => None,
        }
    }

    /// A checked type for a mutable field can become stale through an alias.
    /// Load the field once per attribute access and raise Python's AttributeError
    /// if an intervening effect cleared it.
    pub(super) fn checked_record_receiver(
        &mut self,
        receiver: Expr,
        attr: ast::ExprAttribute<'_>,
    ) -> Expr {
        let Some(payload) = self.types.payload(receiver.ty) else {
            return receiver;
        };
        match payload {
            // Both fields hold native Object handles when set.
            Type::LogFormatter | Type::HandlerLock => {
                return require_object_receiver(receiver, payload, attr.attr().as_str());
            }
            // None shares special methods with strings, but has none of
            // their public operations. Lookup precedes argument evaluation.
            Type::Str | Type::Bytes if !attr.attr().as_str().starts_with('_') => {}
            // Ordinary instance attributes cannot be found on None.
            // Preserve the lookup error even if a declaration or a
            // preceding check suggests that the receiver is present.
            // None has its own special attributes, which cannot share
            // this fast path or a record descriptor.
            Type::Class(_) if !attr.attr().as_str().starts_with("__") => {}
            _ => return receiver,
        }
        let slot = self.hidden(receiver.ty);
        let local = self.local(slot);
        let missing = Expr {
            ty: Type::Bool,
            kind: ExprKind::Builtin(Builtin::IsNone, vec![local.clone()]),
        };
        let suffix = if attr.ctx() == ast::ExprContext::Store {
            " and no __dict__ for setting new attributes"
        } else {
            ""
        };
        let error = Statement::raise(Expr {
            ty: Type::Exception,
            kind: ExprKind::Exception {
                kind: exception_kind("AttributeError").unwrap(),
                message: Some(Box::new(Expr {
                    ty: Type::Str,
                    kind: ExprKind::Str(format!(
                        "'NoneType' object has no attribute '{}'{suffix}",
                        attr.attr()
                    )),
                })),
            },
        });
        Expr {
            ty: payload,
            kind: ExprKind::Scope {
                body: vec![
                    Statement::Assign(slot, receiver),
                    Statement::If(missing, vec![error], vec![]),
                ],
                value: Box::new(Expr {
                    ty: payload,
                    kind: ExprKind::Unwrap(Box::new(local)),
                }),
                clear: vec![slot],
            },
        }
    }

    pub(super) fn iteration_expression(
        &mut self,
        expr: ast::Expr<'_>,
        hint: Option<Type>,
    ) -> Result<Expr, String> {
        let previous = self.iterator_source.replace(expr.range());
        let result = self.boolean_operand(expr, hint);
        self.iterator_source = previous;
        result.map(|value| {
            if value.ty == Type::StringIterable {
                Expr {
                    ty: self.types.list(Type::Str),
                    kind: ExprKind::Builtin(Builtin::StringIterationList, vec![value]),
                }
            } else {
                self.patch_iteration(self.document_iteration(value))
            }
        })
    }

    /// Check a method at an immediate consumer after its receiver has been evaluated.
    pub(super) fn iteration_method_call(
        &mut self,
        call: ast::ExprCall<'_>,
        method: ast::ExprAttribute<'_>,
        class: usize,
        receiver: Expr,
    ) -> Result<Expr, String> {
        let previous = self.iterator_source.replace(call.range());
        let result = self.class_method_call(call, method, class, Some(receiver));
        self.iterator_source = previous;
        result
    }

    /// Body checking and type discovery must see the same statically bound class
    /// and the same narrow permission to initialize a generated frozen record.
    pub(super) fn method_context(&mut self, context: Option<MethodContext>) {
        self.class = context.map(|context| context.receiver);
        let lexical_owner = context.map(|context| {
            let classes = &self.classes.declarations;
            let origin = classes.definitions[context.class].method_origins[context.index];
            classes.ids[&origin]
        });
        self.super_method_owner = context
            .filter(|context| {
                let classes = &self.classes.declarations;
                matches!(
                    context.kind(classes),
                    MethodKind::Instance
                        | MethodKind::Class
                        | MethodKind::Property
                        | MethodKind::PropertySetter
                ) && classes.definitions[context.class].initializer != Some(context.index)
            })
            .and(lexical_owner);
        self.exception_formatter = context.and_then(|ctx| {
            let class = &self.classes.declarations.definitions[ctx.class];
            class.forwarder.as_ref()?;
            match class.methods[ctx.index].name.as_str() {
                "__str__" => Some(false),
                "__repr__" => Some(true),
                _ => None,
            }
        });
        self.super_initializer = context.and_then(|context| {
            let record = &self.classes.declarations.definitions[context.class];
            if record.methods[context.index].name.as_str() != "__init__" {
                return None;
            }
            let storage = lexical_owner
                .and_then(|owner| self.classes.declarations.definitions[owner].storage_base);
            Some(storage.map_or(BaseInitializer::Object, BaseInitializer::Record))
        });
        self.class_receiver = context.and_then(|context| {
            let declaration = &self.classes.declarations.definitions[context.class];
            (context.kind(self.classes.declarations) == MethodKind::Class).then(|| {
                declaration.methods[context.index]
                    .node()
                    .parameters()
                    .iter_non_variadic()
                    .next()
                    .unwrap()
                    .name()
                    .to_string()
            })
        });
        self.initializing =
            context.is_some_and(|context| context.generated_initializer(self.classes.declarations));
    }

    /// An erased receiver shadows module-level bindings with the same name.
    pub(super) fn is_class_receiver(&self, expression: ast::Expr<'_>) -> bool {
        self.class_receiver.as_deref().is_some_and(|receiver| {
            expression
                .as_name_expr()
                .is_some_and(|name| name.id() == receiver)
        })
    }

    /// Checks the lexical root before resolving a static namespace path.
    pub(super) fn has_static_namespace_root(&self, expression: ast::Expr<'_>) -> bool {
        let mut root = expression;
        while let ast::ExprKind::Attribute(attribute) = root.classify() {
            root = attribute.value();
        }
        matches!(root.classify(), ast::ExprKind::Name(name)
            if !self.names.contains_key(name.id())
                && !self.comprehension_targets.contains(name.id()))
    }

    /// Static receiver attributes must not accidentally resolve through an
    /// identically named module import or global binding.
    pub(super) fn resolve(&self, expression: ast::Expr<'_>) -> Option<Binding> {
        let mut root = expression;
        while let ast::ExprKind::Attribute(attribute) = root.classify() {
            root = attribute.value();
        }
        let name = root.as_name_expr()?.id();
        if self.unbound_assert_root(root).is_some() || self.comprehension_targets.contains(name) {
            return None;
        }
        if let ast::ExprKind::Attribute(attr) = expression.classify()
            && let Some(binding) = self.fixed_class_binding(attr)
        {
            return Some(binding);
        }
        if self.class_receiver.as_deref() == Some(name)
            || self.shadowing_locals.contains(name)
            || self
                .names
                .get(name)
                .is_some_and(|&slot| self.parameter_shadows_binding(name, self.locals[slot], true))
        {
            None
        } else {
            let binding = self.graph.resolve(self.module, expression);
            if let Some(Binding::Definition(definition)) = binding {
                let namedtuple = self.types.namedtuple(definition).is_some();
                if namedtuple && self.names.contains_key(name) {
                    return None;
                }
                if namedtuple || self.classes.declarations.ids.contains_key(&definition) {
                    // Static dispatch and constant folding can erase the class name from the IR.
                    self.binding_reads.borrow_mut().insert(definition);
                }
            }
            binding
        }
    }

    /// Resolve a read from an initialized local or a class name. A receiver
    /// expression with effects must still be evaluated by ordinary attribute lowering.
    fn fixed_class_binding(&self, attr: ast::ExprAttribute<'_>) -> Option<Binding> {
        let base = attr.value();
        if let ast::ExprKind::Attribute(parent) = base.classify() {
            let Binding::IntrinsicModule(module) = self.fixed_class_binding(parent)? else {
                return None;
            };
            return module.symbol(attr.attr().as_str());
        }
        let name = base.as_name_expr()?.id();
        let class = if self.class_receiver.as_deref() == Some(name) {
            self.class?
        } else if let Some(&slot) = self.names.get(name) {
            if !self.assigned.contains(&slot) {
                return None;
            }
            let Type::Class(class) = self.locals[slot] else {
                return None;
            };
            class
        } else {
            let Binding::Definition(id) = self.graph.resolve(self.module, base)? else {
                return None;
            };
            *self.classes.declarations.ids.get(&id)?
        };
        let owner = &self.classes.declarations.definitions[class];
        let crate::classes::ClassValue::Binding(binding) =
            owner.static_bindings.get(attr.attr().as_str())?
        else {
            return None;
        };
        self.binding_reads.borrow_mut().insert(owner.definition);
        Some(*binding)
    }

    /// The class binding is usable in static dispatch, never as a runtime value.
    pub(super) fn reject_class_receiver_value(
        &self,
        expression: ast::Expr<'_>,
    ) -> Result<(), String> {
        if self.is_class_receiver(expression) {
            return Err(error(
                self.source,
                &expression,
                "a class receiver is only supported for construction, method access, and JSON schemas",
            ));
        }
        Ok(())
    }

    /// Classes exist only at compile time. `cls` can name its concrete owner in
    /// constructor calls and schema arguments without becoming a storable value.
    pub(super) fn class_reference(&self, expression: ast::Expr<'_>) -> Option<usize> {
        self.class_reference_with_binding(expression, || self.resolve(expression))
    }

    pub(super) fn class_reference_with_binding(
        &self,
        expression: ast::Expr<'_>,
        binding: impl FnOnce() -> Option<Binding>,
    ) -> Option<usize> {
        if self.is_class_receiver(expression) {
            return self.class;
        }
        if let ast::ExprKind::Attribute(a) = expression.classify()
            && let Some(class) = self.class_reference(a.value())
            && let Some(crate::classes::ExceptionAlias::Named(def)) =
                self.classes.declarations.definitions[class]
                    .exception_aliases
                    .get(a.attr().as_str())
        {
            return self.classes.declarations.ids.get(def).copied();
        }
        match binding() {
            Some(Binding::Definition(definition)) => {
                self.classes.declarations.ids.get(&definition).copied()
            }
            _ => None,
        }
    }

    /// Class-valued exception attributes bind as constructors, never as methods.
    /// An upcast receiver selects the override on its concrete record layout.
    pub(super) fn exception_alias_call(
        &mut self,
        call: ast::ExprCall<'_>,
        attr: ast::ExprAttribute<'_>,
        class: usize,
        receiver: Option<Expr>,
    ) -> Result<Option<Expr>, String> {
        if !self.classes.declarations.definitions[class]
            .exception_aliases
            .contains_key(attr.attr().as_str())
        {
            return Ok(None);
        }
        let direct = |checker: &mut Self, id: usize| -> Result<Expr, String> {
            match &checker.classes.declarations.definitions[id].exception_aliases
                [attr.attr().as_str()]
            {
                crate::classes::ExceptionAlias::Builtin { kind, .. } => {
                    checker.simple_exception(call, *kind)
                }
                crate::classes::ExceptionAlias::Named(def) => {
                    if let Some(&layout) = checker.classes.declarations.ids.get(def) {
                        checker.construct(call, layout)
                    } else {
                        checker.simple_exception(call, checker.classes.declarations.exceptions[def])
                    }
                }
            }
        };
        if let Some(receiver) = receiver {
            if self.classes.has_concrete_subclasses(class) {
                return self
                    .dispatch_record(class, receiver, &call, |checker, id, _| {
                        let e = direct(checker, id)?;
                        checker.coerce(e, Type::Exception, &call)
                    })
                    .map(Some);
            }
            let result = direct(self, class)?;
            return Ok(Some(self.evaluated_receiver(Some(receiver), result)));
        }
        direct(self, class).map(Some)
    }

    /// Instance access still evaluates the receiver for class/static methods,
    /// even though their native calls have no receiver parameter.
    pub(super) fn evaluated_receiver(&self, receiver: Option<Expr>, value: Expr) -> Expr {
        match receiver {
            None => value,
            Some(receiver) => Expr {
                ty: value.ty,
                kind: ExprKind::Scope {
                    body: vec![Statement::Expr(receiver)],
                    value: Box::new(value),
                    clear: Vec::new(),
                },
            },
        }
    }

    /// Lower functools.total_ordering over an exact pair. Both operands
    /// are already rooted. Call the selected source slot only once and
    /// evaluate equality only on the edge used by Python's generated method.
    fn total_order(
        &mut self,
        class: usize,
        root: ast::CmpOp,
        op: ast::CmpOp,
        left: Expr,
        right: Expr,
        at: &impl Ranged,
    ) -> Result<Expr, String> {
        use ast::CmpOp::{Gt, GtE, Lt, LtE};
        if self.classes.has_concrete_subclasses(class) {
            return Err(self.unsupported_comparison(at, left.ty, right.ty));
        }
        let name = |op| match op {
            Lt => "__lt__",
            LtE => "__le__",
            Gt => "__gt__",
            GtE => "__ge__",
            _ => unreachable!("ordering operation"),
        };
        let source = &self.classes.declarations.definitions[class].concrete_methods;
        let direct = source.contains(name(op));
        let slot = name(if direct { op } else { root });
        self.require_protocol(class, slot, at)?;
        let first =
            self.record_slot(class, left.clone(), slot, std::slice::from_ref(&right), at)?;
        self.expect(Type::Bool, first.ty, at)?;
        if direct {
            return Ok(first);
        }
        if matches!((root, op), (Lt, GtE) | (LtE, Gt) | (Gt, LtE) | (GtE, Lt)) {
            return Ok(Expr::not(first));
        }
        let operand_type = left.ty;
        let equal = if source.contains("__eq__") {
            self.require_protocol(class, "__eq__", at)?;
            self.slot_equal(left, right, at)?
        } else {
            Self::identity_result(vec![left, right], false)
        };
        let (yes, no) = match (root, op) {
            (Lt, LtE) | (Gt, GtE) => (Expr::boolean(true), equal),
            (LtE, GtE) | (GtE, LtE) => (equal, Expr::boolean(true)),
            (Lt, Gt) | (Gt, Lt) => (Expr::boolean(false), Expr::not(equal)),
            (LtE, Lt) | (GtE, Gt) => (Expr::not(equal), Expr::boolean(false)),
            _ => return Err(self.unsupported_comparison(at, operand_type, operand_type)),
        };
        Ok(Expr {
            ty: Type::Bool,
            kind: ExprKind::Conditional(Box::new(first), Box::new(yes), Box::new(no)),
        })
    }

    /// Compare rooted operands. Python tuple order uses the first *unequal*
    /// field, even if that field's ordering method returns False both ways.
    pub(super) fn record_order(
        &mut self,
        left: Expr,
        right: Expr,
        op: ast::CmpOp,
        at: &impl Ranged,
    ) -> Result<Expr, String> {
        let ty = left.ty;
        debug_assert_eq!(ty, right.ty);
        let compare = |a, b, op| Expr {
            ty: Type::Bool,
            kind: ExprKind::Compare(vec![a, b], vec![op]),
        };
        if self.types.ordered_key(ty) {
            // A boolean is stored as i1. Widen it before signed ordering.
            let convert = Self::scalar_conversion(ty, Type::Int).unwrap_or(Self::enum_text);
            return Ok(compare(convert(left), convert(right), op));
        }
        if matches!(ty, Type::Tuple(_)) && self.types.hashable_key(ty) {
            let mut result = Expr::boolean(false);
            for (i, field) in self.types.fields(ty).unwrap().into_iter().enumerate().rev() {
                if field == Type::None {
                    continue;
                }
                let project = |value: &Expr| Expr {
                    ty: field,
                    kind: ExprKind::Field(Box::new(value.clone()), i),
                };
                let (a, b) = (project(&left), project(&right));
                let equal = compare(a.clone(), b.clone(), ast::CmpOp::Eq);
                let ordered = self.record_order(a, b, op, at)?;
                result = Expr {
                    ty: Type::Bool,
                    kind: ExprKind::Conditional(
                        Box::new(equal),
                        Box::new(result),
                        Box::new(ordered),
                    ),
                };
            }
            return Ok(result);
        }
        if let Type::Class(class) = ty
            && let Some(root) = self.classes.declarations.definitions[class].ordering_root
        {
            return self.total_order(class, root, op, left, right, at);
        }
        if let Type::Class(class) = ty
            && !self.classes.has_concrete_subclasses(class)
        {
            // Both operands have already been evaluated in source order.
            // For exact layouts the left slot wins. An absent slot permits
            // the reflected operation, never an inferred complement.
            let (name, reflected) = match op {
                ast::CmpOp::Lt => ("__lt__", "__gt__"),
                ast::CmpOp::LtE => ("__le__", "__ge__"),
                ast::CmpOp::Gt => ("__gt__", "__lt__"),
                ast::CmpOp::GtE => ("__ge__", "__le__"),
                _ => return Err(self.unsupported_comparison(at, ty, ty)),
            };
            let source = &self.classes.declarations.definitions[class].concrete_methods;
            let (slot, receiver, other) = if source.contains(name) {
                (name, left, right)
            } else if source.contains(reflected) {
                (reflected, right, left)
            } else {
                return Err(self.unsupported_comparison(at, ty, ty));
            };
            self.require_protocol(class, slot, at)?;
            if let Some(method) = self.classes.methods[class].get(slot)
                && !method.asynchronous
                && method.returns == Type::Bool
                && method.params.len() == 2
                && method.params[1].ty == ty
            {
                return self.record_slot(class, receiver, slot, &[other], at);
            }
        }
        Err(self.unsupported_comparison(at, ty, ty))
    }

    pub(super) fn record_text(&mut self, value: Expr, at: &impl Ranged) -> Result<Expr, String> {
        self.record_display(value, at, "__str__")
    }

    pub(super) fn record_repr(&mut self, value: Expr, at: &impl Ranged) -> Result<Expr, String> {
        self.record_display(value, at, "__repr__")
    }

    fn record_display(
        &mut self,
        value: Expr,
        at: &impl Ranged,
        method: &'static str,
    ) -> Result<Expr, String> {
        if let Type::Class(class) = value.ty
            && self.classes.has_concrete_subclasses(class)
        {
            return self.dispatch_record(class, value, at, |checker, _, receiver| {
                checker.direct_record_display(receiver, at, method)
            });
        }
        self.direct_record_display(value, at, method)
    }

    fn direct_record_display(
        &mut self,
        value: Expr,
        at: &impl Ranged,
        method_name: &str,
    ) -> Result<Expr, String> {
        let method = if let Some(id) = self.tuple_class(value.ty) {
            self.classes.methods[id]
                .get(method_name)
                .map(|method| method.id)
        } else if let Type::Class(id) = value.ty {
            let methods = &self.classes.methods[id];
            if method_name == "__str__"
                && let Some(method) = methods.get("__str__")
            {
                Some(method.id)
            } else if self.classes.has_repr_override(id) {
                self.require_protocol(id, "__repr__", at)?;
                let method = methods.get("__repr__").ok_or_else(|| {
                    error(
                        self.source,
                        at,
                        "this representation requires a reachable __repr__ implementation",
                    )
                })?;
                Some(method.id)
            } else if self
                .graph
                .logging_definition("StreamHandler")
                .and_then(|def| self.classes.declarations.ids.get(&def))
                .is_some_and(|&base| self.classes.declarations.subclass(id, base))
            {
                return Err(self.unsupported_builtin("StreamHandler.__repr__", at));
            } else {
                None
            }
        } else {
            None
        };
        let kind = if let Some(id) = method {
            self.calls.insert(id);
            ExprKind::Call(id, ir::CallArgs::positional(vec![value]))
        } else {
            if !dataclass_values::can_format_concrete(value.ty, self.types, self.classes) {
                return Err(error(
                    self.source,
                    at,
                    "generated repr cannot format resource, callable, or custom-repr fields",
                ));
            }
            ExprKind::Builtin(Builtin::Repr, vec![value])
        };
        Ok(Expr {
            ty: Type::Str,
            kind,
        })
    }

    pub(super) fn declared_field(&self, class: usize, name: &str) -> Option<(usize, Type)> {
        // Paths which bypass presence checks cannot use this physical slot.
        if self.classes.declarations.definitions[class]
            .pending_slots
            .contains(name)
        {
            return None;
        }
        let field = self.classes.declarations.definitions[class]
            .fields
            .iter()
            .position(|field| field.name == name)?;
        Some((field, self.classes.fields[class][field]))
    }

    /// A generated initializer fills every declared field. The checked class layout
    /// preserves inherited field types and offsets, including on subclass instances.
    pub(super) fn finite_field_getattr(
        &mut self,
        args: &[Expr],
        call: ast::ExprCall<'_>,
        field_names: Option<Type>,
    ) -> Result<Option<Expr>, String> {
        let [receiver, key, rest @ ..] = args else {
            return Ok(None);
        };
        let Type::Class(class) = receiver.ty else {
            return Ok(None);
        };
        let declaration = &self.classes.declarations.definitions[class];
        if !declaration.generated_initializer
            || !matches!(key.ty, Type::Str | Type::StrLiteral(_))
            || self
                .classes
                .declarations
                .exceptions
                .contains_key(&declaration.definition)
            || rest.len() > 1
            || !call.arguments().keywords().is_empty()
        {
            return Ok(None);
        }
        // Most builtin operands use the ordinary string view. Its input retains
        // the checked Literal domain and still evaluates the original key.
        let names = match &key.kind {
            ExprKind::Str(name) => vec![name.clone()],
            kind => {
                let domain = match kind {
                    ExprKind::Builtin(Builtin::LiteralView, args) => Some(args[0].ty),
                    _ => field_names,
                };
                let Some(names) = domain.and_then(|ty| self.types.literal_strings(ty)) else {
                    return Ok(None);
                };
                names.to_vec()
            }
        };
        let Some(fields) = names
            .into_iter()
            .map(|name| self.declared_field(class, &name).map(|field| (name, field)))
            .collect::<Option<Vec<_>>>()
        else {
            return Ok(None);
        };
        let field_types: Vec<_> = fields.iter().map(|(_, (_, ty))| *ty).collect();
        let Some(result) = self.types.union(&field_types).or_else(|| {
            field_types
                .iter()
                .all(|ty| matches!(ty, Type::Str | Type::Int))
                .then(|| self.types.string_or_int())
        }) else {
            return Ok(None);
        };
        let mut scope = calls::ArgumentScope::default();
        let receiver = scope.hold(self, receiver.clone());
        let key = self.coerce(key.clone(), Type::Str, &call)?;
        let key = scope.hold(self, key);
        if let [default] = rest {
            scope.hold(self, default.clone());
        }
        let mut selected = None;
        for (name, (index, ty)) in fields.into_iter().rev() {
            let value = self.coerce(
                Expr {
                    ty,
                    kind: ExprKind::Field(Box::new(receiver.clone()), index),
                },
                result,
                &call,
            )?;
            selected = Some(if let Some(miss) = selected {
                let test = pipelines::compare(Compare::Equal, key.clone(), unpacking::string(name));
                Expr {
                    ty: result,
                    kind: ExprKind::Conditional(Box::new(test), Box::new(value), Box::new(miss)),
                }
            } else {
                value
            });
        }
        Ok(selected.map(|value| scope.finish(value)))
    }

    /// The common base can describe a read without having storage of its
    /// own. Keep an ABC's declared scalar contract. Otherwise a concrete
    /// property can supply the result layout for a read on a base view.
    /// interface_data_read checks every provider against that layout and
    /// emits an AttributeError on the arms without the member.
    pub(super) fn interface_data_type(&self, class: usize, name: &str) -> Option<Type> {
        let record = &self.classes.declarations.definitions[class];
        if name.starts_with("__")
            || !self.classes.has_concrete_subclasses(class)
            || record.fields.iter().any(|field| field.name == name)
            || record.static_bindings.contains_key(name)
            || record.concrete_methods.contains(name)
            || record.attribute_delegate.is_some()
            || !self.graph.modules[record.definition.module].is_python_source()
        {
            return None;
        }
        if !record.abc {
            if record.abstract_methods.contains(name)
                || self.classes.methods[class].contains_key(name)
            {
                return None;
            }
            // A type-checking-only property leaves no runtime descriptor.
            // Resolve against the actual MRO. Never execute a property to
            // establish the layout or replace a property by a field.
            return self
                .classes
                .declarations
                .concrete_layouts(class)
                .find_map(|layout| {
                    if layout == class || !self.has_property(layout, name) {
                        return None;
                    }
                    let ty = self.classes.methods[layout].get(name)?.returns;
                    (ty != Type::Unrepresented).then_some(ty)
                });
        }
        let hint = record
            .node()
            .body()
            .iter()
            .find_map(|item| match item.classify() {
                ast::StmtKind::AnnAssign(decl)
                    if decl.simple()
                        && decl.value().is_none()
                        && decl.target().as_name_expr().is_some_and(|n| n.id() == name) =>
                {
                    Some(decl.annotation())
                }
                _ => None,
            })?;
        let ty = annotation_in_class(
            hint,
            self.graph,
            record.definition.module,
            self.classes.declarations,
            self.types,
            Some(class),
        )
        .ok()?;
        matches!(
            ty,
            Type::Bool | Type::Str | Type::Bytes | Type::Int | Type::Float
        )
        .then_some(ty)
    }

    pub(super) fn interface_data_read(
        &mut self,
        attribute: ast::ExprAttribute<'_>,
        class: usize,
        receiver: Expr,
        ty: Type,
    ) -> Result<Expr, String> {
        let name = attribute.attr().as_str();
        self.dispatch_record(class, receiver, &attribute, |checker, layout, view| {
            let decl = &checker.classes.declarations.definitions[layout];
            if decl.attribute_delegate.is_some()
                || decl.concrete_methods.contains("__getattr__")
                || !checker.graph.modules[decl.definition.module].is_python_source()
            {
                return Err(error(
                    checker.source,
                    &attribute,
                    "the attribute requires a closed source layout",
                ));
            }
            let value = if let Some(field) = checker.setup_field(view.ty, name) {
                checker.read_setup_field(view, attribute, field)?
            } else if decl.static_bindings.contains_key(name) {
                checker.concrete_attribute(attribute, layout, Some(view), Some(ty))?
            } else if decl.concrete_methods.contains(name) {
                checker.require_protocol(layout, name, &attribute)?;
                if !checker.classes.methods[layout]
                    .get(name)
                    .and_then(|sig| sig.method)
                    .is_some_and(|method| {
                        method.kind(checker.classes.declarations) == MethodKind::Property
                    })
                {
                    return Err(error(
                        checker.source,
                        &attribute,
                        "an instance data read requires a field or a property",
                    ));
                }
                checker.direct_class_attribute(attribute, layout, Some(view), Some(ty))?
            } else if decl.fields.iter().any(|field| field.name == name) {
                let (object, index, layout) = checker.field_value(attribute, view)?;
                checker.loaded_field(attribute, object, index, layout)
            } else {
                calls::failed_call(
                    ty,
                    vec![view],
                    "AttributeError",
                    unpacking::string(format!(
                        "'{}' object has no attribute '{}'",
                        decl.name, name
                    )),
                )
            };
            checker.expect(ty, value.ty, &attribute)?;
            Ok(value)
        })
    }

    pub(super) fn class_attribute(
        &mut self,
        attribute: ast::ExprAttribute<'_>,
        class: usize,
        receiver: Option<Expr>,
        expected: Option<Type>,
    ) -> Result<Expr, String> {
        let guarded = receiver.as_ref().and_then(|value| {
            let ExprKind::Local(slot) = value.kind else {
                return None;
            };
            self.present_fields.iter().find_map(|proof| match *proof {
                PresentField::Getter {
                    slot: owner,
                    class: base,
                    storage,
                    read,
                } if owner == slot && class == base && attribute.range() == read => Some(storage),
                _ => None,
            })
        });
        let value = if self.classes.has_concrete_subclasses(class)
            && let Some(receiver) = receiver
        {
            self.dispatch_record(class, receiver, &attribute, |checker, layout, receiver| {
                checker.concrete_attribute(attribute, layout, Some(receiver), expected)
            })?
        } else {
            self.concrete_attribute(attribute, class, receiver, expected)?
        };
        // Keep both calls, including their exceptions and source locations.
        // Only project the result after the concrete descriptor has run.
        if guarded == Some(value.ty)
            && let Some(ty) = self.types.payload(value.ty)
        {
            return Ok(Expr {
                ty,
                kind: ExprKind::Unwrap(Box::new(value)),
            });
        }
        Ok(value)
    }

    /// A subclass may supply its own plain data or a property for inherited data.
    fn concrete_attribute(
        &mut self,
        attribute: ast::ExprAttribute<'_>,
        class: usize,
        receiver: Option<Expr>,
        expected: Option<Type>,
    ) -> Result<Expr, String> {
        use crate::classes::ClassValue;
        let decl = &self.classes.declarations.definitions[class];
        if decl
            .deprecated_forwards
            .contains_key(attribute.attr().as_str())
        {
            return Err(error(
                self.source,
                &attribute,
                "a deprecated forwarding method requires a direct call",
            ));
        }
        // A string in the class dictionary does not rename the type.
        // The class lookup uses the type descriptor ahead of that string.
        if receiver.is_none()
            && attribute.attr().as_str() == "__name__"
            && matches!(
                decl.static_bindings.get("__name__"),
                Some(ClassValue::String(_))
            )
        {
            self.binding_reads.borrow_mut().insert(decl.definition);
            return Ok(unpacking::string(decl.name.clone()));
        }
        if self.implicit_documentation(class, attribute.attr().as_str()) {
            self.binding_reads.borrow_mut().insert(decl.definition);
            let value = self.initial_documentation(class, &attribute)?;
            return self.data_attribute(class, attribute, receiver, value);
        }
        // A bare class lookup sees the original default. Instance reads
        // keep using the field written by __init__, including after mutation.
        if receiver.is_none()
            && decl.dataclass.is_none()
            && self
                .classes
                .declarations
                .exceptions
                .contains_key(&decl.definition)
            && decl.fields.iter().any(|field| {
                field.name == attribute.attr().as_str()
                    && matches!(&field.default, Some(crate::classes::FieldDefault::Scalar(value))
                        if value.node().is_none_literal_expr())
            })
        {
            self.binding_reads.borrow_mut().insert(decl.definition);
            return Ok(Expr::none());
        }
        let value = match decl.static_bindings.get(attribute.attr().as_str()) {
            Some(ClassValue::Runtime { owner, ordinal }) => {
                self.binding_reads.borrow_mut().insert(decl.definition);
                let value = self.globals.class_value(*owner, *ordinal).ok_or_else(|| {
                    error(
                        self.source,
                        &attribute,
                        "class value is read before its declaration",
                    )
                })?;
                return self.data_attribute(class, attribute, receiver, value);
            }
            Some(ClassValue::String(text)) => unpacking::string(text.clone()),
            Some(ClassValue::DisabledHash) => Expr::none(),
            Some(ClassValue::ExceptionInteger(n)) => Expr::integer(*n),
            Some(ClassValue::Strings { owner, ordinal, .. }) => {
                self.globals.class_value(*owner, *ordinal).ok_or_else(|| {
                    error(
                        self.source,
                        &attribute,
                        "class tuple is read before its declaration",
                    )
                })?
            }
            _ => return self.direct_class_attribute(attribute, class, receiver, expected),
        };
        self.binding_reads.borrow_mut().insert(decl.definition);
        Ok(self.evaluated_receiver(receiver, value))
    }

    pub(super) fn missing_class_member(
        &self,
        class: usize,
        name: &str,
        node: &impl Ranged,
        diagnostic: &str,
    ) -> Failure {
        if name == "quantize" && self.decimal_class(class) {
            return self.unsupported_builtin("Decimal.quantize", node);
        }
        if matches!(
            name,
            "addTypeEqualityFunc"
                | "assertIsInstance"
                | "assertNotIsInstance"
                | "assertIsSubclass"
                | "assertNotIsSubclass"
                | "assertNotHasAttr"
                | "assertStartsWith"
                | "assertNotStartsWith"
                | "assertEndsWith"
                | "assertNotEndsWith"
                | "assertSequenceEqual"
                | "assertTupleEqual"
        ) && self.unittest_case(class)
        {
            return self.unsupported_builtin(name, node);
        }
        if self.native_mock(class) && !name.starts_with('_') {
            return self.unsupported_builtin("live unittest.mock.Mock attributes", node);
        }
        if matches!(name, "loadTestsFromName" | "loadTestsFromNames")
            && self.unittest_subclass(class, "TestLoader")
        {
            return self.unsupported_builtin(name, node);
        }
        error(self.source, node, diagnostic)
    }

    pub(super) fn read_property(
        &mut self,
        signature: &Signature,
        attribute: ast::ExprAttribute<'_>,
        receiver: Expr,
    ) -> Result<Expr, String> {
        let signature = if let Some(inference) = self.inference {
            inference.callable_signature(signature, 1, None, self, &attribute)?
        } else {
            Cow::Borrowed(signature)
        };
        let context = signature.method.unwrap();
        self.calls.insert(signature.id);
        if let Some(&(ready, value)) = self
            .classes
            .cached_properties
            .get(&(context.class, context.index))
        {
            if context.class != context.receiver {
                return Err(error(
                    self.source,
                    &attribute,
                    "super() cannot read a cached property",
                ));
            }
            return Ok(self.cached_property(receiver, &signature, ready, value));
        }
        Ok(self.accessor_call(
            &signature,
            attribute,
            ir::CallArgs::positional(vec![receiver]),
        ))
    }

    pub(super) fn direct_class_attribute(
        &mut self,
        attribute: ast::ExprAttribute<'_>,
        class: usize,
        receiver: Option<Expr>,
        expected: Option<Type>,
    ) -> Result<Expr, String> {
        let name = attribute.attr().as_str();
        if receiver.is_some() && self.graph.receiver_method(name) && !name.starts_with("__") {
            self.require_receiver_methods(class, name, &attribute)?;
        } else if matches!(
            name,
            "__call__" | "__repr__" | "__getstate__" | "__setstate__" | "__replace__"
        ) || self.graph.receiver_method(name)
        {
            self.require_protocol(class, name, &attribute)?;
        }
        if self.mock_implementation_method(class, attribute.attr().as_str()) {
            return Err(error(
                self.source,
                &attribute,
                "private native mock operations cannot be accessed directly",
            ));
        }
        if attribute.attr().as_str() == "__module__" && self.fraction_class(class) {
            return Ok(self.evaluated_receiver(receiver, unpacking::string("fractions")));
        }
        if attribute.attr().as_str() == "__float__" && self.decimal_class(class) {
            return Err(self.unsupported_builtin("Decimal.__float__", &attribute));
        }
        if !exposed_method(attribute.attr().as_str()) {
            return Err(error(
                self.source,
                &attribute,
                "special methods cannot be used as function values",
            ));
        }
        let name = attribute.attr().as_str();
        let Some(signature) = self.classes.methods[class].get(name) else {
            return Err(self.missing_class_member(class, name, &attribute, "unknown class member"));
        };
        match signature.method.unwrap().kind(self.classes.declarations) {
            MethodKind::Property => {
                let receiver = receiver.ok_or_else(|| {
                    error(self.source, &attribute, "a property requires an instance")
                })?;
                self.read_property(signature, attribute, receiver)
            }
            MethodKind::Instance => self.callable_value(signature, receiver, expected, &attribute),
            MethodKind::PropertySetter => unreachable!("setters are resolved only on assignment"),
            kind @ (MethodKind::Class | MethodKind::Static) => {
                let owner = (kind == MethodKind::Class).then(|| self.record_class_object(class));
                let value = self.callable_value(signature, owner, expected, &attribute)?;
                Ok(self.evaluated_receiver(receiver, value))
            }
        }
    }

    /// Property calls first execute the getter, then invoke its returned value;
    /// ordinary methods use the existing source-ordered argument binder directly.
    pub(super) fn class_method_call(
        &mut self,
        call: ast::ExprCall<'_>,
        attribute: ast::ExprAttribute<'_>,
        class: usize,
        receiver: Option<Expr>,
    ) -> Result<Expr, String> {
        if self.classes.has_concrete_subclasses(class)
            && let Some(receiver) = receiver
        {
            self.dispatch_record(class, receiver, &call, |checker, class, receiver| {
                checker.direct_method_call(call, attribute, class, Some(receiver))
            })
        } else {
            self.direct_method_call(call, attribute, class, receiver)
        }
    }

    /// Copy each concrete factory result before joining the virtual call's branches. The
    /// factory itself keeps its exact dictionary type for every other caller.
    pub(super) fn copied_factory_mapping(
        &mut self,
        call: ast::ExprCall<'_>,
        shape: (Type, Type),
    ) -> Result<Option<Expr>, String> {
        let ast::ExprKind::Attribute(copy) = call.func().classify() else {
            return Ok(None);
        };
        if copy.attr().as_str() != "copy"
            || !call.arguments().is_empty()
            || shape.1 != Type::ObjectValue
        {
            return Ok(None);
        }
        let ast::ExprKind::Call(factory) = copy.value().classify() else {
            return Ok(None);
        };
        let ast::ExprKind::Attribute(method) = factory.func().classify() else {
            return Ok(None);
        };
        let Some(slot) = method
            .value()
            .as_name_expr()
            .and_then(|name| self.names.get(name.id()))
        else {
            return Ok(None);
        };
        let Type::Class(class) = self.locals[*slot] else {
            return Ok(None);
        };
        if !factory.arguments().is_empty()
            || !self.classes.declarations.definitions[class]
                .has_literal_hook(method.attr().as_str())
        {
            return Ok(None);
        }
        let receiver = self.expr(method.value())?;
        self.dispatch_record(class, receiver, &call, |checker, layout, receiver| {
            let mapping = checker.direct_method_call(factory, method, layout, Some(receiver))?;
            checker.fresh_mapping_copy(mapping, shape, &call)
        })
        .map(Some)
    }

    /// Specialize NodeVisitor.visit for one concrete, sealed node type.
    /// Use Python's actual class name. The method is an implicit use, so
    /// reachability must retain the override and its transitive callees.
    fn visit_record(
        &mut self,
        call: ast::ExprCall<'_>,
        attribute: ast::ExprAttribute<'_>,
        class: usize,
        receiver: Expr,
    ) -> Result<Expr, String> {
        let fail = |source: &phase::Source| {
            error(
                source,
                &call,
                "ast.NodeVisitor.visit requires a concrete node and an ordinary visitor method",
            )
        };
        let Some([argument]) = call.arguments().args().as_array() else {
            return Err(fail(self.source));
        };
        if !call.arguments().keywords().is_empty() {
            return Err(fail(self.source));
        }
        // Classify without lowering an argument twice or looking through
        // a property. The ordinary call binder evaluates the argument.
        let node =
            match argument.classify() {
                ast::ExprKind::Name(name) => self.names.get(name.id()).and_then(|&slot| match self
                    .locals[slot]
                {
                    Type::Class(id) if !self.classes.has_concrete_subclasses(id) => Some(id),
                    _ => None,
                }),
                ast::ExprKind::Call(constructor) => self.class_reference(constructor.func()),
                _ => None,
            };
        let generic = attribute.attr().as_str() == "generic_visit";
        let Some(node) = node.filter(|_| !generic) else {
            let value = self.expr(argument)?;
            return self.visit_syntax(call, class, receiver, value, generic);
        };
        let definitions = &self.classes.declarations.definitions;
        let visited = &definitions[node];
        let visitor = &definitions[class];
        let shadowed = |record: &crate::classes::Class<'_>, key: &str| {
            record.static_bindings.contains_key(key)
                || record.fields.iter().any(|field| field.name == key)
                || record.abstract_methods.contains(key)
        };
        if !self.graph.modules[visited.definition.module].is_python_source()
            || self.types.is_value_struct(Type::Class(node))
            || visitor.attribute_delegate.is_some()
            || ["__class__", "__getattribute__", "__name__", "__new__"]
                .iter()
                .any(|&key| shadowed(visited, key) || visited.concrete_methods.contains(key))
            || ["visit", "generic_visit", "__getattribute__", "__getattr__"]
                .iter()
                .any(|&key| shadowed(visitor, key))
            || visitor.concrete_methods.contains("__getattr__")
            || visitor.concrete_methods.contains("__getattribute__")
        {
            return Err(fail(self.source));
        }
        let target = format!("visit_{}", visited.name);
        if shadowed(visitor, &target) {
            return Err(fail(self.source));
        }
        let name = if self.classes.source_method(class, &target).is_some() {
            target.as_str()
        } else {
            "generic_visit"
        };
        // A fallback needs a real implementation. Never silently swallow
        // an unknown node or pretend that its children have been visited.
        self.require_protocol(class, name, &attribute)?;
        if !self.classes.methods[class]
            .get(name)
            .is_some_and(|signature| {
                signature.method.is_some_and(|method| {
                    method.kind(self.classes.declarations) == MethodKind::Instance
                })
            })
        {
            return Err(fail(self.source));
        }
        let mut b = ast::Builder::for_rewrite();
        let value = b.copy_node(attribute.value());
        let attr = crate::syntax::ident(&mut b, attribute.attr().range(), name);
        let root = b.add(ast::build::ExprAttribute {
            range: attribute.range(),
            value,
            attr,
            ctx: attribute.ctx(),
        });
        let tree = b.finish_tree(root);
        let handler = tree.root();
        let result = self.direct_method_call(call, handler, class, Some(receiver))?;
        // The typeshed stub accepts AST. CPython also dispatches on record
        // class names. Use the selected handler's checked parameter type for
        // this argument only, after the ordinary binder has accepted it.
        self.graph
            .checked_argument_type(self.module, argument.range());
        Ok(result)
    }

    fn direct_method_call(
        &mut self,
        call: ast::ExprCall<'_>,
        attribute: ast::ExprAttribute<'_>,
        class: usize,
        receiver: Option<Expr>,
    ) -> Result<Expr, String> {
        let name = attribute.attr().as_str();
        if receiver.is_some() && self.graph.receiver_method(name) && !name.starts_with("__") {
            self.require_receiver_methods(class, name, &attribute)?;
        } else if matches!(
            name,
            "__call__" | "__repr__" | "__getstate__" | "__setstate__" | "__replace__"
        ) || self.graph.receiver_method(name)
        {
            self.require_protocol(class, name, &attribute)?;
        }
        if self.mock_implementation_method(class, attribute.attr().as_str()) {
            return Err(error(
                self.source,
                &attribute,
                "private native mock operations cannot be accessed directly",
            ));
        }
        if matches!(attribute.attr().as_str(), "visit" | "generic_visit")
            && let Some(value) = &receiver
            && let declarations = &self.classes.declarations.definitions
            && std::iter::once(&class)
                .chain(&declarations[class].bases)
                .any(|&id| {
                    let record = &declarations[id];
                    record.node().arguments().as_ref().is_some_and(|args| {
                        matches!(args.args().as_array(), Some([base])
                        if self.graph.resolve(record.definition.module, base)
                            == Some(Binding::Intrinsic(Intrinsic::Named("ast.NodeVisitor"))))
                    })
                })
        {
            let method = attribute.attr().as_str();
            self.require_protocol(class, method, &attribute)?;
            if self.classes.source_method(class, method).is_none() {
                return self.visit_record(call, attribute, class, value.clone());
            }
        }
        if attribute.attr().as_str() == "get"
            && self.classes.declarations.definitions[class].mapping
            && !self.classes.methods[class].contains_key("get")
            && let Some(value) = &receiver
        {
            return self.mapping_get(call, value.clone());
        }
        if calls::unpacked_keywords(call)
            && !self.classes.methods[class]
                .get(attribute.attr().as_str())
                .is_some_and(|method| {
                    if calls::rest_keywords(call, &method.params).1.is_some() {
                        return true;
                    }
                    // The receiver occupies one positional slot. The ordinary
                    // binder also checks for its name in **rest unless it was
                    // positional-only. A descriptor is not an instance method.
                    receiver.is_some()
                        && method.method.is_some_and(|source| {
                            source.kind(self.classes.declarations) == MethodKind::Instance
                        })
                        && method
                            .params
                            .get(1..)
                            .is_some_and(|params| calls::rest_keywords(call, params).1.is_some())
                })
        {
            return Err(error(
                self.source,
                &call,
                "keyword argument unpacking is unsupported",
            ));
        }
        if attribute.attr().as_str() == "__float__" && self.decimal_class(class) {
            return Err(self.unsupported_builtin("Decimal.__float__", &call));
        }
        if !exposed_method(attribute.attr().as_str())
            && attribute.attr().as_str() != "__contains__"
            && !(attribute.attr().as_str() == "__hash__"
                && self.classes.declarations.definitions[class]
                    .dataclass
                    .is_some()
                && self.classes.methods[class].contains_key("__hash__"))
            && !(self.classes.declarations.definitions[class].mapping
                && matches!(attribute.attr().as_str(), "__getitem__" | "__len__"))
        {
            return Err(error(
                self.source,
                &call,
                "special methods cannot be called directly",
            ));
        }
        if matches!(
            attribute.attr().as_str(),
            "loadTestsFromModule" | "loadTestsFromTestCase"
        ) && let Some(object) = &receiver
            && let Some(suite) =
                self.unittest_load_suite(call, attribute.attr().as_str(), class, object)?
        {
            return Ok(suite);
        }
        if attribute.attr().as_str() == "__enter__"
            && call.arguments().is_empty()
            && let Some(value) = &receiver
            && self.inherits_context_enter(class)
        {
            return Ok(value.clone());
        }
        if attribute.attr().as_str() == "debug"
            && !self.classes.methods[class].contains_key("debug")
            && self.unittest_subclass(class, "_SuiteMember")
        {
            return Err(self.unsupported_builtin("unittest debug fixtures", &call));
        }
        if attribute.attr().as_str() == "_declaredCaseMethods"
            && let Some(object) = &receiver
            && self.graph.modules[self.module].is_bundled("unittest")
            && self.unittest_case(class)
            && call.arguments().is_empty()
        {
            return self.unittest_declared_methods(class, object.clone(), call);
        }
        if attribute.attr().as_str() == "_runRegistered"
            && let Some(object) = &receiver
            && let Some(value) = self.unittest_run_registered(call, class, object)?
        {
            return Ok(value);
        }
        if attribute.attr().as_str() == "getTestCaseNames"
            && let Some(object) = &receiver
            && let Some(names) = self.unittest_loader_names(call, class, object)?
        {
            return Ok(names);
        }
        if attribute.attr().as_str() == "assertIsInstance"
            && let Some(receiver) = &receiver
            && let Some(checked) = self.unittest_text_instance(call, class, receiver)?
        {
            return Ok(checked);
        }
        if matches!(attribute.attr().as_str(), "assertIn" | "assertNotIn")
            && let Some(receiver) = &receiver
            && let Some(checked) =
                self.unittest_membership(call, attribute.attr().as_str(), class, receiver)?
        {
            return Ok(checked);
        }
        if matches!(attribute.attr().as_str(), "assertIs" | "assertIsNot")
            && self.unittest_case(class)
            && !self.classes.methods[class].contains_key(attribute.attr().as_str())
            && let Some(receiver) = &receiver
        {
            return self.unittest_identity(
                call,
                receiver,
                attribute.attr().as_str() == "assertIsNot",
            );
        }
        if !self.classes.methods[class].contains_key(attribute.attr().as_str())
            && let Some(receiver) = &receiver
            && let Some(result) =
                self.adapter_event(class, receiver, attribute.attr().as_str(), call)?
        {
            return Ok(result);
        }
        if matches!(attribute.attr().as_str(), "assertEqual" | "assertListEqual")
            && let Some(receiver) = &receiver
            && let Some(checked) =
                self.unittest_equality(call, attribute.attr().as_str(), class, receiver)?
        {
            return Ok(checked);
        }
        if matches!(
            attribute.attr().as_str(),
            "assertRaises" | "assertRaisesRegex"
        ) && !self.classes.methods[class].contains_key(attribute.attr().as_str())
            && let Some(receiver) = &receiver
            && let Some(context) =
                self.unittest_assert_raises(call, class, receiver, attribute.attr().as_str())?
        {
            return Ok(context);
        }
        if matches!(attribute.attr().as_str(), "object" | "multiple")
            && self.bundled_mock_class(class, "_PatchFactory")
        {
            for arg in call
                .arguments()
                .args()
                .iter()
                .chain(call.arguments().keywords().iter().map(|kw| kw.value()))
            {
                if self.class_reference(arg).is_none()
                    && !matches!(
                        self.resolve(arg),
                        Some(Binding::Module(_) | Binding::IntrinsicModule(_))
                    )
                {
                    self.expr(arg)?;
                }
            }
            return Err(self.unsupported_builtin(
                &format!("unittest.mock.patch.{}", attribute.attr().as_str()),
                &call,
            ));
        }
        if attribute.attr().as_str() == "dict"
            && self.bundled_mock_class(class, "_PatchFactory")
            && let Some(object) = &receiver
        {
            return self.mock_dictionary_call(call, class, object.clone());
        }
        if self.native_mock(class)
            && let Some(object) = &receiver
            && !self.classes.methods[class].contains_key(attribute.attr().as_str())
        {
            let child = self.mock_child(class, object.clone(), attribute)?;
            return self.record_mock_call(call, class, child);
        }
        if let Some(crate::classes::ClassValue::Runtime { owner, ordinal }) =
            self.classes.declarations.definitions[class]
                .static_bindings
                .get(attribute.attr().as_str())
            && let Some(name) = self.globals.class_constructor(*owner, *ordinal)
        {
            // Resolve on the concrete class. Evaluate and release the receiver
            // before arguments, and retain the read for initialization checks.
            let callee = self.concrete_attribute(attribute, class, receiver, None)?;
            let result = self.named_builtin_call(call, name)?;
            return Ok(self.evaluated_receiver(Some(callee), result));
        }
        let signature = self.classes.methods[class]
            .get(attribute.attr().as_str())
            .ok_or_else(|| {
                self.missing_class_member(
                    class,
                    attribute.attr().as_str(),
                    &call,
                    "unknown class method",
                )
            })?
            .clone();
        let kind = signature.method.unwrap().kind(self.classes.declarations);
        if self.classes.keyword_copies.contains(&signature.id)
            && let Some(receiver) = receiver
        {
            if !call.arguments().args().is_empty() {
                return Err(error(
                    self.source,
                    &call,
                    "asdict copy methods accept only keyword fields",
                ));
            }
            let method = signature.method.unwrap();
            let owner = &self.classes.declarations.definitions[method.class];
            let params = &owner.methods[method.index].node().parameters();
            if !params.any_positional_only()
                && let Some(first) = params.iter_positional_or_keyword().next()
                && call
                    .arguments()
                    .keywords()
                    .iter()
                    .any(|kw| kw.arg().as_deref() == Some(first.name().as_str()))
            {
                return Err(error(
                    self.source,
                    &call,
                    "the bound receiver is already supplied",
                ));
            }
            self.graph
                .source_reads(
                    owner.method_origins[method.index].module,
                    &HashSet::new(),
                    self.binding_reads.get_mut(),
                )
                .visit_body(owner.methods[method.index].node().body());
            return self.copy_with_keywords(class, receiver, call.arguments().keywords(), &call);
        }
        if self.classes.generators.contains(&signature.id)
            && self.iterator_source != Some(call.range())
        {
            return Err(error(
                self.source,
                &call,
                "a record generator requires an immediate iterable consumer",
            ));
        }
        if kind == MethodKind::Property {
            calls::reject_unpacking(call, self.source)?;
            let value = self.class_attribute(attribute, class, receiver, None)?;
            return self.invoke(call, value);
        }
        let (receiver, discarded) = match kind {
            MethodKind::Instance => (receiver, None),
            MethodKind::Class => (Some(self.record_class_object(class)), receiver),
            _ => (None, receiver),
        };
        let skip = usize::from(receiver.is_some());
        let value = self.source_call(call, &signature, receiver, skip)?;

        Ok(self.evaluated_receiver(discarded, value))
    }

    /// Expose a concrete class through a positional Callable. Its call ABI
    /// can be narrower than the constructor's full signature. Supply only
    /// immutable scalar defaults, never references to a caller's locals.
    pub(super) fn positional_factory(
        &self,
        class: usize,
        base: usize,
        ty: Type,
        params: Vec<Type>,
        at: ast::Expr<'_>,
    ) -> Result<Expr, String> {
        let declared = &self.classes.declarations.definitions[class];
        let invalid = || {
            error(
                self.source,
                &at,
                "class initializer does not implement this positional factory",
            )
        };
        if self.fraction_class(class)
            || (class != base && !declared.bases.contains(&base))
            || !declared.can_instantiate()
            || declared.enum_members.is_some()
        {
            return Err(invalid());
        }
        let init = self.classes.methods[class]
            .get("__init__")
            .ok_or_else(invalid)?;
        let Some((receiver, formals)) = init.params.split_first() else {
            return Err(invalid());
        };
        if !receiver.kind.accepts_positional()
            || params.len() > formals.len()
            || formals[..params.len()]
                .iter()
                .any(|p| !p.kind.accepts_positional())
        {
            return Err(invalid());
        }
        let result = Type::Class(base);
        let id = self.call_result_adapter(params, init.id, result, &at, |args| {
            let mut supplied = args.values.into_iter();
            let mut values = Vec::with_capacity(formals.len());
            for p in formals {
                let value = if let Some(arg) = supplied.next() {
                    self.coerce(arg, p.ty, &at)?
                } else if (p.kind.accepts_positional() || p.kind == ParameterKind::KeywordOnly)
                    && let Some(default) = &p.default
                    && calls::literal_default(default)
                    && default.ty == p.ty
                {
                    default.clone()
                } else {
                    return Err(invalid());
                };
                values.push(value);
            }
            Ok(self.register_logging_handler(
                class,
                Expr {
                    ty: Type::Class(class),
                    kind: ExprKind::Construct {
                        initializer: init.id,
                        args: ir::CallArgs::positional(values),
                    },
                },
            ))
        })?;
        self.types.register_factory_view(id, ty, class);
        Ok(Expr {
            ty,
            kind: ExprKind::Callable {
                function: id,
                receiver: None,
            },
        })
    }

    /// The two declarations must share a most-specific nominal constructor.
    /// Use its checked signature for both arms. Binding names, defaults,
    /// covariance and the adapter for each concrete class still go through
    /// the same validation as an explicit type[Base] annotation.
    pub(super) fn conditional_constructor(&self, value: ast::ExprIf<'_>) -> Option<Type> {
        let classes = self.classes.declarations;
        let class = |arm: ast::Expr<'_>| {
            if !matches!(
                arm.classify(),
                ast::ExprKind::Name(_) | ast::ExprKind::Attribute(_)
            ) {
                return None;
            }
            let Binding::Definition(def) = self.resolve(arm)? else {
                return None;
            };
            classes.ids.get(&def).copied()
        };
        let a = class(value.body())?;
        let b = class(value.orelse())?;
        self.shared_constructor(a, b).map(|(_, ty)| ty)
    }

    pub(super) fn shared_constructor(&self, a: usize, b: usize) -> Option<(usize, Type)> {
        let classes = self.classes.declarations;
        let shared = std::iter::once(a)
            .chain(classes.definitions[a].bases.iter().copied())
            .filter(|&parent| classes.subclass(b, parent));
        let base = shared.clone().find(|&candidate| {
            shared
                .clone()
                .all(|other| classes.subclass(candidate, other))
        })?;
        let init = self.classes.methods[base].get("__init__")?;
        let params = init.params.iter().skip(1).map(|p| p.ty).collect::<Vec<_>>();
        if params.contains(&Type::Unrepresented) {
            return None;
        }
        Some((base, self.types.record_constructor(base, params)))
    }

    /// Build a capture-free constructor. Each call allocates the concrete subclass
    /// and runs its initializer; storing the class never retains a handler instance.
    pub(super) fn record_constructor_value(
        &mut self,
        class: usize,
        base: usize,
        ty: Type,
        at: ast::Expr<'_>,
    ) -> Result<Expr, String> {
        if self.fraction_class(class) {
            return Err(self.unsupported_builtin("Fraction constructor callback", &at));
        }
        let declared = &self.classes.declarations.definitions[class];
        if declared.deprecated_forwards.contains_key("__init__") {
            return Err(error(
                self.source,
                &at,
                "a deprecated forwarding constructor requires a direct call",
            ));
        }
        if (class != base && !declared.bases.contains(&base)) || !declared.can_instantiate() {
            return Err(error(
                self.source,
                &at,
                "expected a concrete subclass of the declared factory class",
            ));
        }
        let initializer = self.classes.methods[class].get("__init__").ok_or_else(|| {
            error(
                self.source,
                &at,
                "class factory requires an annotated initializer",
            )
        })?;
        let (params, returns) = self.types.signature(ty).unwrap();
        if !initializer
            .params
            .iter()
            .skip(1)
            .map(|p| p.ty)
            .eq(params.iter().copied())
            || initializer
                .params
                .iter()
                .skip(1)
                .any(|p| p.kind == ParameterKind::Variadic)
            || (class != base && {
                // The caller binds the base's parameter names and defaults.
                // A new initializer must have exactly the same call contract.
                let parent = &self.classes.declarations.definitions[base];
                let inherited =
                    declared
                        .initializer
                        .zip(parent.initializer)
                        .is_some_and(|(child, root)| {
                            declared.method_origins[child] == parent.method_origins[root]
                        });
                !inherited
                    && self.classes.methods[base]
                        .get("__init__")
                        .is_none_or(|root| {
                            let formal = &root.params[1..];
                            root.params[0].kind != initializer.params[0].kind
                                // A bound receiver cannot be supplied again.
                                // Its name only affects accepted rest keywords.
                                || (root.params[0].kind != ParameterKind::PositionalOnly
                                    && root.params[0].name != initializer.params[0].name
                                    && formal.iter().any(|p| p.kind == ParameterKind::KeywordRest))
                                || formal.len() != params.len()
                                || formal.iter().zip(&initializer.params[1..]).any(|(a, b)| {
                                    a.kind != b.kind
                                        || a.ty != b.ty
                                        || (a.kind != ParameterKind::PositionalOnly
                                            && a.name != b.name)
                                        || a.default.is_some()
                                        || b.default.is_some()
                                })
                        })
            })
        {
            return Err(error(
                self.source,
                &at,
                "subclass initializer does not match the factory signature",
            ));
        }
        let constructor = initializer.id;
        let id = self.call_result_adapter(params, constructor, returns, &at, |args| {
            Ok(self.register_logging_handler(
                class,
                Expr {
                    ty: Type::Class(class),
                    kind: ExprKind::Construct {
                        initializer: constructor,
                        args,
                    },
                },
            ))
        })?;
        self.types.register_constructor(id, class);
        Ok(Expr {
            ty,
            kind: ExprKind::Callable {
                function: id,
                receiver: None,
            },
        })
    }

    /// Use the declaration's fixed class object when an operation observes the
    /// class instead of invoking its constructor adapter.
    pub(super) fn class_object_view(&self, value: Expr) -> Expr {
        if self.types.constructor_base(value.ty).is_some() {
            Expr {
                ty: Type::BuiltinClass,
                kind: ExprKind::Builtin(Builtin::ConstructorClass, vec![value]),
            }
        } else {
            value
        }
    }

    /// A base-typed factory can be any concrete subclass, including one with
    /// a different metaclass. Only use the builtin metaclass when it is exact.
    pub(super) fn has_plain_factory_metaclass(&self, factory: Type) -> bool {
        self.types.constructor_base(factory).is_some_and(|base| {
            self.classes.declarations.concrete_layouts(base).all(|id| {
                let class = &self.classes.declarations.definitions[id];
                !class.abc && class.enum_members.is_none()
            })
        })
    }

    pub(super) fn decimal_class(&self, class: usize) -> bool {
        let decl = &self.classes.declarations.definitions[class];
        decl.name == "Decimal" && self.graph.modules[decl.definition.module].is_bundled("decimal")
    }

    /// Decimal accepts exact scalar values without first converting a Python int through str().
    fn decimal_constructor(
        &mut self,
        call: ast::ExprCall<'_>,
        class: usize,
    ) -> Result<Expr, String> {
        let arg = match (call.arguments().args(), call.arguments().keywords()) {
            (items0, items1)
                if let Some([]) = items0.as_array()
                    && let Some([]) = items1.as_array() =>
            {
                None
            }
            (items0, items1)
                if let Some([arg]) = items0.as_array()
                    && let Some([]) = items1.as_array() =>
            {
                Some(arg)
            }
            (items0, items1)
                if let Some([]) = items0.as_array()
                    && let Some([kw]) = items1.as_array()
                    && kw.arg().as_deref() == Some("value") =>
            {
                Some(kw.value())
            }
            _ => {
                return Err(error(
                    self.source,
                    &call,
                    "Decimal requires a supported scalar value",
                ));
            }
        };
        let text = if let Some(arg) = arg {
            let value = Self::string_value(self.expr(arg)?);
            match value.ty {
                ty if ty == Type::Class(class) => return Ok(value),
                Type::Str => value,
                Type::Int | Type::Bool => {
                    let integer = if value.ty == Type::Bool {
                        Expr {
                            ty: Type::Int,
                            kind: ExprKind::Builtin(Builtin::Int(None), vec![value]),
                        }
                    } else {
                        value
                    };
                    Expr {
                        ty: Type::Str,
                        kind: ExprKind::Builtin(Builtin::DecimalIntegerText, vec![integer]),
                    }
                }
                _ => {
                    return Err(error(
                        self.source,
                        &arg,
                        "native Decimal construction requires a string, integer or Decimal",
                    ));
                }
            }
        } else {
            Expr {
                ty: Type::Str,
                kind: ExprKind::Str("0".into()),
            }
        };
        let initializer = self.classes.methods[class]["__init__"].id;
        self.calls.insert(initializer);
        Ok(Expr {
            ty: Type::Class(class),
            kind: ExprKind::Construct {
                initializer,
                args: ir::CallArgs::positional(vec![text]),
            },
        })
    }

    /// A failed allocation still evaluates and retains the call operands in source order.
    pub(super) fn failed_construction(
        &mut self,
        class: usize,
        call: ast::ExprCall<'_>,
        exception: &str,
        message: String,
    ) -> Result<Expr, String> {
        calls::reject_unpacking(call, self.source)?;
        let mut inputs = Vec::new();
        for value in call.arguments().args() {
            inputs.push(self.expr(value)?);
        }
        for keyword in call.arguments().keywords() {
            inputs.push(self.expr(keyword.value())?);
        }
        Ok(calls::failed_call(
            Type::Class(class),
            inputs,
            exception,
            unpacking::string(message),
        ))
    }

    /// The ordinary source binder also serves a directly resolved constructor.
    /// Keep exception, generated and provider initializers on their own paths.
    pub(super) fn mapped_class(
        &self,
        call: ast::ExprCall<'_>,
        binding: Option<Binding>,
    ) -> Option<usize> {
        let Binding::Definition(id) = binding? else {
            return None;
        };
        let classes = self.classes.declarations;
        let &class = classes.ids.get(&id)?;
        let declared = &classes.definitions[class];
        if !self.graph.modules[id.module].is_python_source()
            || !declared.can_instantiate()
            || declared.dataclass.is_some()
            || declared.enum_members.is_some()
            || declared.generated_initializer
            || classes.exceptions.contains_key(&id)
            || declared.forwarder.is_some()
            || declared.positional_payload
        {
            return None;
        }
        let signature = self.classes.methods[class].get("__init__")?;
        calls::named_mapping(call, &signature.params)?;
        Some(class)
    }

    fn initializer_arguments(
        &mut self,
        call: ast::ExprCall<'_>,
        signature: &Signature,
        receiver: Option<Expr>,
        scope: &mut calls::ArgumentScope,
    ) -> Result<ir::CallArgs, String> {
        // The implicit receiver already occupies a slot before allocation.
        // Keep its declaration through emission when **rest could receive
        // that same name. This applies to explicit base initializers too.
        let rest = signature
            .params
            .iter()
            .any(|p| p.kind == ParameterKind::KeywordRest);
        let scoped = rest || calls::unpacked_keywords(call);
        if scoped || self.inference.is_some() || signature.module_defaults().next().is_some() {
            Ok(self
                .bind_source(call, signature, receiver, 1, scoped.then_some(scope))?
                .1)
        } else {
            self.arguments(call, &signature.params[1..], receiver)
        }
    }

    pub(super) fn construct(
        &mut self,
        call: ast::ExprCall<'_>,
        class: usize,
    ) -> Result<Expr, String> {
        self.check_unittest_class_fixtures(call, class)?;
        let definitions = &self.classes.declarations.definitions;
        let declaration = &definitions[class];
        if let Some((owner, guard)) = std::iter::once(declaration)
            .chain(declaration.bases.iter().map(|&id| &definitions[id]))
            .find_map(|owner| owner.allocation_guard.as_ref().map(|guard| (owner, guard)))
        {
            calls::reject_unpacking(call, self.source)?;
            if let Some(kw) = call
                .arguments()
                .keywords()
                .iter()
                .find(|kw| kw.arg().as_deref() == Some(guard.receiver.as_str()))
            {
                let message = format!(
                    "{}.__new__() got multiple values for argument '{}'",
                    owner.name, guard.receiver
                );
                let result = self.failed_construction(class, call, "TypeError", message)?;
                self.graph.checked_repeated_keyword(self.module, kw.range());
                return Ok(result);
            }
            if owner.definition == declaration.definition {
                return self.failed_construction(
                    class,
                    call,
                    "AssertionError",
                    guard.message.clone(),
                );
            }
        }
        if self.fraction_class(class)
            && !self.graph.modules[self.module].is_bundled(crate::modules::FRACTION_CLASS)
        {
            return self.fraction_constructor(call, class);
        }
        if self.decimal_class(class) {
            return self.decimal_constructor(call, class);
        }
        if self.classes.declarations.definitions[class]
            .forwarder
            .is_some()
        {
            return self.forwarding_exception(call, class);
        }
        if self.classes.declarations.definitions[class]
            .enum_members
            .as_ref()
            .is_some_and(|members| members.plain || members.int_enum || members.http.is_some())
        {
            self.reject_builtin_keywords(call)?;
            let Some([value]) = call.arguments().args().as_array() else {
                return Err(error(self.source, &call, "Enum lookup requires one value"));
            };
            let ty = self.classes.declarations.instance(class);
            let value = self.expr(value)?;
            if value.ty == ty {
                return Ok(value);
            }
            if self
                .types
                .members(value.ty)
                .is_some_and(|members| members == [Type::Str, ty])
            {
                let slot = self.hidden(value.ty);
                let test = Expr {
                    ty: Type::Bool,
                    kind: ExprKind::Builtin(
                        Builtin::IsInstance(vec![ir::InstanceType::Exact(ty)]),
                        vec![self.local(slot)],
                    ),
                };
                let member = Expr {
                    ty,
                    kind: ExprKind::Builtin(Builtin::UnionProject, vec![self.local(slot)]),
                };
                let text = Expr {
                    ty: Type::Str,
                    kind: ExprKind::Builtin(Builtin::UnionProject, vec![self.local(slot)]),
                };
                let lookup = Expr {
                    ty,
                    kind: ExprKind::Builtin(Builtin::EnumLookup(class), vec![text]),
                };
                return Ok(Expr {
                    ty,
                    kind: ExprKind::Scope {
                        body: vec![Statement::Assign(slot, value)],
                        value: Box::new(Expr {
                            ty,
                            kind: ExprKind::Conditional(
                                Box::new(test),
                                Box::new(member),
                                Box::new(lookup),
                            ),
                        }),
                        clear: vec![slot],
                    },
                });
            }
            let members = self.classes.declarations.definitions[class]
                .enum_members
                .as_ref();
            let pass_object =
                value.ty == Type::PlainObject && members.is_some_and(|m| m.object_values);
            let pass_int = value.ty == Type::Int
                && (matches!(ty, Type::IntEnum(_) | Type::StrEnum(_))
                    || members.is_some_and(|m| m.plain_integer()));
            let text = if pass_object || pass_int {
                value
            } else {
                self.coerce(value, Type::Str, &call)?
            };
            return Ok(Expr {
                ty,
                kind: ExprKind::Builtin(Builtin::EnumLookup(class), vec![text]),
            });
        }
        if !self.classes.declarations.definitions[class]
            .abstract_methods
            .is_empty()
        {
            let declaration = &self.classes.declarations.definitions[class];
            let message =
                mapping_abc::abstract_message(&declaration.name, &declaration.abstract_methods);
            return self.abstract_class_call(class, call, message);
        }
        if self.classes.declarations.definitions[class]
            .enum_members
            .is_some()
        {
            return Err(error(
                self.source,
                &call,
                "StrEnum lookup by value is unsupported; use a declared member",
            ));
        }
        // Binding erases the distinction between omitted, positional and keyword arguments.
        let positional_payload = self.classes.declarations.definitions[class].positional_payload;
        let supplied_positionally = !call.arguments().args().is_empty();
        if positional_payload {
            calls::reject_unpacking(call, self.source)?;
        }
        // A generator may enter a fixed initializer whose first operation is
        // list(parameter). Only move that consumption past literal arguments.
        let materialized = self.immediate_constructor_input(call, class);
        let call = &materialized.as_ref().map_or(call, syntax::Syntax::node);
        let signature = &self.classes.methods[class]["__init__"];
        if let Some(&parent) = self.classes.forwarded_initializers.get(&signature.id)
            && let Some(error) = self.forwarded_init_error(class, parent, *call, signature)?
        {
            return Ok(error);
        }
        let mut scope = calls::ArgumentScope::default();
        let args = if let Some(normalizer) = self.normalized_record_input(class) {
            let params = &signature.params[1..];
            let mut normalized = None;
            let args = self.arguments_with(*call, params, None, |checker, index, value| {
                if params[index].name == normalizer.field
                    && matches!(value.classify(), ast::ExprKind::Dict(_))
                {
                    let call = normalizer.call;
                    let mut b = ast::Builder::for_rewrite();
                    let func = b.copy_node(call.func());
                    let original = call.arguments().keywords().at(0);
                    let arg = original.arg().map(|name| b.copy_node(name));
                    let replacement = b.copy_node(value);
                    let keyword = b.add(ast::build::Keyword {
                        range: original.range(),
                        arg,
                        value: replacement,
                    });
                    let root = syntax::call(
                        &mut b,
                        call.range(),
                        func,
                        call.arguments().range(),
                        [],
                        [keyword],
                    );
                    let conversion = b.finish_tree(root);
                    normalized = Some(value.range());
                    checker.construct(conversion.root(), normalizer.wrapper)
                } else {
                    checker.direct_argument(value, params[index].ty, params[index].sign_only)
                }
            })?;
            if let Some(range) = normalized {
                self.graph.resolve_read(
                    normalizer.module,
                    normalizer.call.func(),
                    self.binding_reads.get_mut(),
                );
                // A keyword diagnostic covers its original spelling, including ** unpacking.
                let module = &self.graph.modules[self.module];
                let nodes = ast::find_node::covering_node(module.parsed.syntax().into(), range);
                let operand = nodes
                    .ancestors()
                    .take_while(|node| call.range().contains_range(node.range()))
                    .find_map(|node| match node.classify() {
                        ast::AnyNode::Keyword(kw) => Some(kw.range()),
                        _ => None,
                    })
                    .unwrap_or(range);
                self.graph.checked_argument_type(self.module, operand);
            }
            args
        } else {
            self.initializer_arguments(*call, signature, None, &mut scope)?
        };
        self.calls.insert(signature.id);
        if positional_payload {
            let declaration = &self.classes.declarations.definitions[class];
            let mut bound = args.into_formal_order();
            if bound.len() != 1
                || bound[0].ty != Type::Int
                || self.classes.fields[class].as_slice() != [Type::Int, Type::ObjectValue]
                || declaration.exception_argument_slot() != 1
            {
                return Err(error(
                    self.source,
                    call,
                    "unsupported positional exception layout",
                ));
            }
            // The proof permits a single parameter-to-slot store. Evaluate
            // the argument once and build the inherited positional tuple.
            let code = scope.hold(self, bound.remove(0));
            let values = if supplied_positionally {
                vec![code.clone()]
            } else {
                Vec::new()
            };
            let tuple = Expr {
                ty: self.types.tuple(values.iter().map(|v| v.ty).collect()),
                kind: ExprKind::Tuple(values),
            };
            let args = scope.hold(self, tuple.into_object_value());
            let record = scope.finish(Expr {
                ty: Type::Class(class),
                kind: ExprKind::Builtin(Builtin::RecordFromFields, vec![code, args]),
            });
            return Ok(self.wrap_exception_record(class, record));
        }
        let args = self.warn_forwarded_call(signature, *call, args, &mut scope);
        let record = scope.finish(Expr {
            ty: Type::Class(class),
            kind: ExprKind::Construct {
                initializer: signature.id,
                args,
            },
        });
        let record = self.register_logging_handler(class, record);
        let record = self.wrap_exception_record(class, record);
        Ok(record)
    }

    /// Attach the concrete class and display methods after the complete constructor succeeds.
    pub(super) fn wrap_exception_record(&mut self, class: usize, record: Expr) -> Expr {
        let decl = &self.classes.declarations.definitions[class];
        if let Some(&kind) = self.classes.declarations.exceptions.get(&decl.definition) {
            let text = self.classes.methods[class].get("__str__").map(|m| m.id);
            let repr = self.classes.methods[class].get("__repr__").map(|m| m.id);
            self.calls.extend(text);
            self.calls.extend(repr);
            return Expr {
                ty: Type::NamedException(class),
                kind: ExprKind::Builtin(
                    Builtin::NamedException {
                        kind,
                        message_field: decl.exception_argument_slot(),
                        tuple_args: self.exception_tuple_slot(class),
                        text,
                        repr,
                        dataclass_repr: decl.dataclass.is_some_and(|d| d.repr),
                    },
                    vec![record],
                ),
            };
        }
        record
    }

    /// Install the native message slot used by the exception's args and formatting.
    fn set_exception_message(
        &mut self,
        class: usize,
        message: ast::Expr<'_>,
    ) -> Result<Expr, String> {
        let ty = self.types.optional(Type::Str);
        let message_value = self.expr_expected(message, Type::Str)?;
        let value = self.coerce(message_value, ty, &message)?;
        Ok(self.store_exception_arguments(class, value))
    }

    /// Materialize all base arguments before exposing the tuple through the exception.
    fn set_exception_arguments(
        &mut self,
        class: usize,
        nodes: ast::NodeList<'_, ast::kind::Expr>,
    ) -> Result<Expr, String> {
        let mut values = Vec::with_capacity(nodes.len());
        for node in nodes {
            let value = Self::string_value(self.expr(node)?);
            // A tuple field can retain the function and render its name.
            // validate_functions checks every target after inference. This
            // grants no right to invoke an erased pointer.
            if !self.boxable_value(value.ty) && !matches!(value.ty, Type::Callable(_)) {
                return Err(error(
                    self.source,
                    &node,
                    "unsupported native exception argument type",
                ));
            }
            values.push(value);
        }
        let tuple = Expr {
            ty: self.types.tuple(values.iter().map(|v| v.ty).collect()),
            kind: ExprKind::Tuple(values),
        };
        let field = self.classes.declarations.definitions[class].exception_argument_slot();
        let args = match self.classes.fields[class][field] {
            Type::ObjectValue => tuple.into_object_value(),
            ty if ty == tuple.ty => tuple,
            _ => return Err("exception argument layout changed after signature inference".into()),
        };
        Ok(self.store_exception_arguments(class, args))
    }

    fn store_exception_arguments(&self, class: usize, value: Expr) -> Expr {
        let field = self.classes.declarations.definitions[class].exception_argument_slot();
        Expr {
            ty: Type::None,
            kind: ExprKind::Scope {
                body: vec![Statement::set_field(self.local(0), field, value)],
                value: Box::new(Expr::none()),
                clear: Vec::new(),
            },
        }
    }

    pub(super) fn explicit_exception_initializer(
        &mut self,
        call: ast::ExprCall<'_>,
    ) -> Result<Option<Expr>, String> {
        if self.super_initializer.is_some()
            && let Some(class) = self.class
            && self
                .classes
                .declarations
                .exceptions
                .contains_key(&self.classes.declarations.definitions[class].definition)
            && let Some((base, receiver, args)) =
                crate::classes::explicit_message_initializer(&self.graph.modules[self.module], call)
            && self.names.get(receiver) == Some(&0)
            && !self.names.contains_key(base)
        {
            return self.set_exception_arguments(class, args).map(Some);
        }
        Ok(None)
    }

    /// Start lookup after the declaring class and bind that implementation to the same object.
    pub(super) fn call_super_method(
        &mut self,
        call: ast::ExprCall<'_>,
        method: ast::ExprAttribute<'_>,
        base: usize,
    ) -> Result<Expr, String> {
        // Explicit super calls can expose NotImplemented. They do not
        // go through the operator's exact-layout test and reflected fallback.
        if method.attr().as_str() == "__eq__"
            && self
                .classes
                .source_method(base, "__eq__")
                .is_some_and(|(owner, body)| {
                    crate::classes::equality_class_guard(self.graph, owner.module, body).is_some()
                })
        {
            return Err(error(
                self.source,
                &method,
                "a guarded equality slot requires an operator comparison",
            ));
        }
        if self.graph.receiver_method(method.attr().as_str()) {
            self.require_protocol(base, method.attr().as_str(), &method)?;
        }
        let signature = self.classes.methods[base]
            .get(method.attr().as_str())
            .filter(|sig| {
                sig.method.unwrap().kind(self.classes.declarations) == MethodKind::Instance
            })
            .ok_or_else(|| {
                error(
                    self.source,
                    &method,
                    "super() requires a known base instance method",
                )
            })?
            .clone();
        if !self.assigned.contains(&0) {
            return Err(error(
                self.source,
                &method,
                "super() requires a bound first argument",
            ));
        }
        let receiver = self.coerce(self.local(0), Type::Class(base), &method)?;
        self.source_call(call, &signature, Some(receiver), 1)
    }

    /// Call the lexical parent on the existing receiver, consuming the explicit first argument.
    pub(super) fn call_direct_base_initializer(
        &mut self,
        call: ast::ExprCall<'_>,
    ) -> Result<Option<Expr>, String> {
        let (Some(BaseInitializer::Record(base)), Some(class)) =
            (self.super_initializer, self.class)
        else {
            return Ok(None);
        };
        let declarations = &self.classes.declarations.definitions;
        let owner = &declarations[class];
        let init = &owner.methods[owner.initializer.expect("initializer context")];
        if !crate::classes::direct_base_init(
            self.graph,
            self.module,
            declarations[base].definition,
            init.node(),
            call,
        ) {
            return Ok(None);
        }
        let rebound = crate::syntax::bind_receiver(call);
        let bound = rebound.root();
        let receiver = call
            .arguments()
            .args()
            .at(0)
            .as_name_expr()
            .expect("checked direct base receiver");
        self.call_record_base_initializer(base, bound, self.names[receiver.id()])
            .map(Some)
    }

    pub(super) fn call_super_initializer(
        &mut self,
        call: ast::ExprCall<'_>,
    ) -> Result<Expr, String> {
        if let Some(id) = self.class
            && matches!(self.super_initializer, Some(BaseInitializer::Object))
            && let class = &self.classes.declarations.definitions[id]
            && class.text_wrapper()
            && crate::classes::resolved_super_init(self.graph, self.module, call)
        {
            let stream = self.text_wrapper(call, class.concrete_methods.contains("__del__"))?;
            return Ok(Expr {
                ty: Type::None,
                kind: ExprKind::Scope {
                    body: vec![Statement::set_field(self.local(0), 0, stream)],
                    value: Box::new(Expr::none()),
                    clear: Vec::new(),
                },
            });
        }
        if let Some(class) = self.class
            && !matches!(self.super_initializer, Some(BaseInitializer::Record(_)))
            && self
                .classes
                .declarations
                .exceptions
                .contains_key(&self.classes.declarations.definitions[class].definition)
            && !self.names.contains_key("super")
            && !self.graph.modules[self.module]
                .bindings
                .contains_key("super")
        {
            if self.exception_tuple_slot(class) && call.arguments().keywords().is_empty() {
                return self.set_exception_arguments(class, call.arguments().args());
            }
            let Some([message]) = call.arguments().args().as_array() else {
                return Err(error(
                    self.source,
                    &call,
                    "fixed exception payloads require one string argument to super().__init__",
                ));
            };
            if !call.arguments().keywords().is_empty() {
                return Err(error(
                    self.source,
                    &call,
                    "exception messages do not accept keyword arguments",
                ));
            }
            return self.set_exception_message(class, message);
        }
        // An initializer defined at the root of a checked record lineage finds
        // object.__init__, including when that initializer runs on a subclass.
        if matches!(self.super_initializer, Some(BaseInitializer::Object))
            && !self.names.contains_key("super")
            && !self.graph.modules[self.module]
                .bindings
                .contains_key("super")
            && call.arguments().is_empty()
        {
            return Ok(Expr::none());
        }
        let base = self
            .super_initializer
            .and_then(|base| match base {
                BaseInitializer::Record(base) => Some(base),
                BaseInitializer::Object => None,
            })
            .filter(|_| {
                !self.names.contains_key("super")
                    && !self.graph.modules[self.module]
                        .bindings
                        .contains_key("super")
            })
            .ok_or_else(|| {
                error(
                    self.source,
                    &call,
                    "super().__init__ requires an explicit subclass initializer",
                )
            })?;
        let receiver = self
            .class
            .and_then(|id| {
                let class = &self.classes.declarations.definitions[id];
                let init = &class.methods[class.initializer?];
                let first = init.node().parameters().iter_non_variadic().next()?;
                self.names.get(first.name().as_str()).copied()
            })
            .ok_or_else(|| error(self.source, &call, "cannot locate the initializer receiver"))?;
        self.call_record_base_initializer(base, call, receiver)
    }

    fn call_record_base_initializer(
        &mut self,
        base: usize,
        call: ast::ExprCall<'_>,
        receiver: usize,
    ) -> Result<Expr, String> {
        let record = &self.classes.declarations.definitions[base];
        if calls::has_unpacking(call)
            && !(calls::unpacked_keywords(call)
                && !calls::starred(call)
                && self.graph.modules[record.definition.module].is_python_source()
                && !record.generated_initializer
                && record.allocation_guard.is_none()
                && record.forwarder.is_none()
                && record.dataclass.is_none()
                && record.enum_members.is_none()
                && !self
                    .classes
                    .declarations
                    .exceptions
                    .contains_key(&record.definition)
                && self.classes.methods[base]
                    .get("__init__")
                    .is_some_and(|signature| {
                        calls::named_mapping(call, &signature.params).is_some()
                            || calls::rest_keywords(call, &signature.params[1..])
                                .1
                                .is_some()
                    }))
        {
            return Err(error(self.source, &call, calls::UNSUPPORTED_UNPACKING));
        }
        if self.classes.declarations.definitions[base]
            .allocation_guard
            .is_some()
        {
            if call.arguments().is_empty() {
                return Ok(Expr::none());
            }
            return Err(error(
                self.source,
                &call,
                "object.__init__ requires an empty argument list",
            ));
        }
        let signature = self.classes.methods[base]["__init__"].clone();
        if self.classes.declarations.definitions[base].generated_initializer
            && self.classes.methods[base].contains_key("__post_init__")
        {
            return Err(error(
                self.source,
                &call,
                "a base initializer with a dynamic post-init hook is unsupported",
            ));
        }
        let receiver = Expr {
            ty: Type::Class(base),
            kind: ExprKind::Builtin(Builtin::RecordView, vec![self.local(receiver)]),
        };
        let mut scope = calls::ArgumentScope::default();
        let args = self.initializer_arguments(call, &signature, Some(receiver), &mut scope)?;
        self.calls.insert(signature.id);
        let args = self.warn_forwarded_call(&signature, call, args, &mut scope);
        Ok(scope.finish(Expr {
            ty: Type::None,
            kind: ExprKind::Call(signature.id, args),
        }))
    }

    fn immediate_constructor_input(
        &self,
        call: ast::ExprCall<'_>,
        class: usize,
    ) -> Option<syntax::Syntax<ast::kind::ExprCall>> {
        let class = &self.classes.declarations.definitions[class];
        let index = class.initializer?;
        let init = &class.methods[index];
        let first = init
            .node().body()
            .iter()
            .find(|stmt| !matches!(stmt.classify(), ast::StmtKind::Expr(e) if e.value().is_string_literal_expr()))?;
        let (targets, value) = crate::classes::initializer_assignment(init.node(), first)?;
        let list = value.as_call_expr()?;
        if !self
            .graph
            .reads_builtin(class.method_origins[index].module, list.func(), "list")
            || !list.arguments().keywords().is_empty()
        {
            return None;
        }
        let Some([ast::ExprKind::Name(parameter)]) = list
            .arguments()
            .args()
            .as_array()
            .map(|nodes| nodes.map(|node| node.classify()))
        else {
            return None;
        };
        let positional = init
            .node()
            .parameters()
            .iter_non_variadic()
            .skip(1)
            .position(|p| p.name() == parameter.id())?;
        let generator = |expr: ast::Expr<'_>| {
            matches!(expr.classify(), ast::ExprKind::Generator(_))
                || matches!(expr.classify(), ast::ExprKind::Call(c) if self.resolve(c.func()) == Some(Binding::Intrinsic(Intrinsic::Ndiff)))
        };
        let inert = |expr: ast::Expr<'_>| {
            matches!(
                expr.classify(),
                ast::ExprKind::NumberLiteral(_)
                    | ast::ExprKind::BooleanLiteral(_)
                    | ast::ExprKind::StringLiteral(_)
                    | ast::ExprKind::BytesLiteral(_)
                    | ast::ExprKind::NoneLiteral(_)
            )
        };
        let argument = if let Some(value) = call.arguments().args().get(positional) {
            if !generator(value)
                || !call
                    .arguments()
                    .args()
                    .slice(positional + 1..)
                    .iter()
                    .all(inert)
                || !call.arguments().keywords().iter().all(|k| inert(k.value()))
            {
                return None;
            }
            value
        } else {
            let i = call.arguments().keywords().iter().position(|k| {
                k.arg()
                    .as_ref()
                    .is_some_and(|n| n.as_str() == parameter.id())
            })?;
            if !generator(call.arguments().keywords().at(i).value())
                || !call
                    .arguments()
                    .keywords()
                    .slice(i + 1..)
                    .iter()
                    .all(|k| inert(k.value()))
            {
                return None;
            }
            call.arguments().keywords().at(i).value()
        };
        // A materialized list can be traversed repeatedly. A generator
        // or ndiff iterator cannot. In x = list(x), later reads already
        // refer to the new list. Otherwise prove the read in list(x) is
        // the only one, including in targets and nested scopes.
        let replaces_input = targets
            .single()
            .and_then(ast::Expr::as_name_expr)
            .is_some_and(|n| n.id() == parameter.id());
        if call
            .arguments()
            .args()
            .iter()
            .any(ast::Expr::is_starred_expr)
            || call
                .arguments()
                .keywords()
                .iter()
                .any(|kw| kw.arg().is_none())
            || (!replaces_input
                && ast::helpers::any_over_body(init.node().body(), |expr| {
                    matches!(expr.classify(), ast::ExprKind::Name(n)
                    if (n.id() == parameter.id() && !ast::AstNode::is_same_node(n, parameter))
                        || matches!(n.id(), "locals" | "vars" | "eval" | "exec"))
                }))
        {
            return None;
        }
        let mut b = ast::Builder::for_rewrite();
        let root = b.rewrite_node(call, &mut Materialize(argument));
        Some(syntax::Syntax::finish(b, root))
    }

    /// A generated constructor immediately consuming asdict of the same frozen scalar
    /// record can read the original fields directly. Dictionary overrides still run
    /// once, in source order, including values replaced by a later key.
    pub(super) fn dataclass_copy(
        &mut self,
        call: ast::ExprCall<'_>,
    ) -> Result<Option<Expr>, String> {
        let Some([keyword]) = call.arguments().keywords().as_array() else {
            return Ok(None);
        };
        if keyword.arg().is_some() || !call.arguments().args().is_empty() {
            return Ok(None);
        }
        let (spread, updates) = match keyword.value().classify() {
            ast::ExprKind::Dict(dict) => {
                let Some(first) = dict.items().first() else {
                    return Ok(None);
                };
                if first.key.is_some() {
                    return Ok(None);
                }
                (first.value, Some(dict.items().iter().skip(1)))
            }
            value => (value.view(), None),
        };
        let ast::ExprKind::Call(asdict) = spread.classify() else {
            return Ok(None);
        };
        if self.resolve(asdict.func()) != Some(Binding::Intrinsic(Intrinsic::AsDict)) {
            return Ok(None);
        }
        let Some(class) = self.class_reference(call.func()) else {
            return Ok(None);
        };
        let Some([input]) = asdict.arguments().args().as_array() else {
            return Ok(None);
        };
        let declaration = &self.classes.declarations.definitions[class];
        if !asdict.arguments().keywords().is_empty()
            || !declaration.generated_initializer
            || !declaration.dataclass.is_some_and(|options| options.frozen)
            || !self.classes.fields[class]
                .iter()
                .all(|&ty| self.types.asdict_scalar(ty))
        {
            return Err(error(
                self.source,
                &call,
                "asdict constructor expansion requires a frozen dataclass containing scalar fields",
            ));
        }
        let source = self.expr_expected(input, Type::Class(class))?;
        let slot = self.hidden(source.ty);
        let mut body = vec![Statement::Assign(slot, source)];
        let mut clear = vec![slot];
        let mut values = self.classes.fields[class]
            .iter()
            .enumerate()
            .map(|(field, &ty)| Expr {
                ty,
                kind: ExprKind::Field(Box::new(self.local(slot)), field),
            })
            .collect::<Vec<_>>();
        for item in updates.into_iter().flatten() {
            let Some(ast::ExprKind::StringLiteral(key)) = item.key.map(|k| k.classify()) else {
                return Err(error(
                    self.source,
                    &item.value,
                    "asdict overrides require literal field names",
                ));
            };
            let field = declaration
                .fields
                .iter()
                .position(|field| field.name == key.value().to_str())
                .ok_or_else(|| {
                    error(
                        self.source,
                        &key,
                        "unknown field in asdict constructor expansion",
                    )
                })?;
            let value = self.expr_expected(item.value, values[field].ty)?;
            let temporary = self.hidden(value.ty);
            body.push(Statement::Assign(temporary, value));
            clear.push(temporary);
            values[field] = self.local(temporary);
        }
        let signature = &self.classes.methods[class]["__init__"];
        let order = signature.params[1..]
            .iter()
            .map(|parameter| {
                declaration
                    .fields
                    .iter()
                    .position(|field| field.name == parameter.name)
                    .unwrap()
            })
            .collect();
        // The field checks above own this unpacked argument's type diagnostic.
        self.graph
            .checked_argument_type(self.module, keyword.range());
        self.calls.insert(signature.id);
        let ty = Type::Class(class);
        let value = Expr {
            ty,
            kind: ExprKind::Construct {
                initializer: signature.id,
                args: ir::CallArgs {
                    values,
                    order,
                    site: ir::CallSite::None,
                    exhaustive_enum_match: false,
                },
            },
        };
        clear.reverse();
        Ok(Some(Expr {
            ty,
            kind: ExprKind::Scope {
                body,
                value: Box::new(value),
                clear,
            },
        }))
    }
}

#[cfg(test)]
mod node_visitor_tests {
    use crate::{CompileOptions, compile};

    #[test]
    fn inherited_visit_is_reachable_without_naming_its_target() {
        let demo = include_str!("../../../../tests/fixtures/classes/node_visitor.py");
        for reachable_only in [true, false] {
            let options = CompileOptions {
                reachable_only,
                ..Default::default()
            };
            compile(demo, &options).unwrap();
        }
    }

    #[test]
    fn the_selected_visitor_still_checks_its_node_parameter() {
        let source = include_str!("../../../../tests/fixtures/classes/node_visitor.py")
            .replace(
                "def visit_Count(self, node: Count)",
                "def visit_Count(self, node: Other)",
            )
            .replace("self.bias + node.value", "self.bias + len(node.label)")
            .replace("self.bias - node.value", "self.bias - len(node.label)");
        for reachable_only in [true, false] {
            let options = CompileOptions {
                reachable_only,
                ..Default::default()
            };
            assert!(compile(&source, &options).is_err());
        }
    }

    #[test]
    fn a_missing_handler_does_not_discard_the_visit() {
        let source = "import ast\nclass Reader(ast.NodeVisitor):\n    def __init__(self) -> None:\n        self.n = 0\nclass Item:\n    def __init__(self) -> None:\n        self.value = 3\nReader().visit(Item())\n";
        assert!(compile(source, &CompileOptions::default()).is_err());
    }
}
