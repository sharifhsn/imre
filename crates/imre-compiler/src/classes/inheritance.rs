//! Resolve one concrete layout lineage and infer straight-line constructor fields.

use super::*;
use ruff_text_size::Ranged;

pub(super) fn resolve<'syntax>(
    graph: &SourceGraph,
    nodes: &[(DefinitionId, ClassSource<'syntax>)],
    ids: &HashMap<DefinitionId, usize>,
    exceptions: &exceptions::Declarations,
) -> Result<Vec<Class<'syntax>>, Report> {
    fn build<'syntax>(
        id: usize,
        graph: &SourceGraph,
        nodes: &[(DefinitionId, ClassSource<'syntax>)],
        ids: &HashMap<DefinitionId, usize>,
        exceptions: &exceptions::Declarations,
        layouts: &mut [Option<Class<'syntax>>],
        path: &mut Vec<usize>,
    ) -> Result<(), Report> {
        if layouts[id].is_some() {
            return Ok(());
        }
        let (definition, ref source) = nodes[id];
        let node = source.node();
        let module = &graph.modules[definition.module];
        if path.contains(&id) || path.len() >= 64 {
            return Err(module.diagnostic(&node, "cyclic or too deeply nested class lineage"));
        }
        path.push(id);
        let mut base: Option<usize> = None;
        let mut mixin = None;
        let mut leading_mixin = false;
        if let Some(args) = &node.arguments() {
            for argument in args.args() {
                if graph.is_protocol_base(definition.module, argument) {
                    return Err(module.diagnostic(
                        &argument,
                        "Protocol inheritance is unsupported. Use a concrete base class",
                    ));
                }
                if context_base(graph, definition.module, argument) {
                    if args.args().len() != 1 || !args.keywords().is_empty() {
                        return Err(
                            module.diagnostic(&argument, "context managers require a single base")
                        );
                    }
                    continue;
                }
                if mapping_base(graph, definition.module, argument)
                    || (args.args().len() == 1
                        && graph
                            .session
                            .builtin_object_base(definition.module, argument))
                {
                    continue;
                }
                match graph.resolve(definition.module, argument) {
                    // NodeVisitor introduces no instance storage. Reachable
                    // calls still require a concrete visit method or handler.
                    Some(Binding::Intrinsic(Intrinsic::Named(
                        "io.TextIOWrapper" | "ast.NodeVisitor",
                    ))) if args.args().len() == 1 && args.keywords().is_empty() => {}
                    Some(Binding::Intrinsic(
                        Intrinsic::StrEnum | Intrinsic::StandardEnum | Intrinsic::IntEnum,
                    )) if args.args().len() == 1 && args.keywords().is_empty() => {}
                    Some(Binding::Intrinsic(Intrinsic::Abc)) => {}
                    Some(Binding::Definition(source)) if ids.contains_key(&source) => {
                        if source.module != definition.module
                            && let Some(name) = graph.modules[source.module].python_subclasses()
                        {
                            return Err(module.diagnostic(
                                &argument,
                                &format!("unsupported native base ({name})"),
                            ));
                        }
                        if source.module == definition.module
                            && source.statement >= definition.statement
                        {
                            return Err(module
                                .diagnostic(&argument, "a base class must already be defined"));
                        }
                        let next = ids[&source];
                        build(next, graph, nodes, ids, exceptions, layouts, path)?;
                        if layouts[next].as_ref().unwrap().attribute_delegate.is_some() {
                            return Err(module.diagnostic(
                                &argument,
                                "overriding inherited __getattr__ delegation is unsupported",
                            ));
                        }
                        if layouts[next].as_ref().unwrap().text_wrapper() {
                            return Err(module.diagnostic(
                                &argument,
                                "native text streams require a direct TextIOWrapper base",
                            ));
                        }
                        if let Some(first) = base {
                            let parent: &Class = layouts[first].as_ref().unwrap();
                            if parent.bases.contains(&next) {
                                continue;
                            }
                            if args.args().len() == 2 && first != next {
                                let second = layouts[next].as_ref().unwrap();
                                if method_only_mixin(graph, second)
                                    || fieldless_sibling(parent, second)
                                    || shared_layout_sibling(graph, parent, second)
                                    || class_data_mixin(graph, parent, second)
                                {
                                    mixin = Some(next);
                                    continue;
                                }
                                if !second.bases.contains(&first)
                                    && independent_leading_mixin(graph, parent, second)
                                {
                                    base = Some(next);
                                    mixin = Some(first);
                                    leading_mixin = true;
                                    continue;
                                }
                            }
                            return Err(module.diagnostic(
                                &argument,
                                "multiple independent base classes are unsupported",
                            ));
                        } else {
                            base = Some(next);
                        }
                    }
                    _ if argument.is_call_expr() => {
                        return Err(module.diagnostic(&argument, "computed base classes are unsupported. Name a fixed-layout class directly"));
                    }
                    _ => {
                        let origin = match argument.classify() {
                            ast::ExprKind::Subscript(subscript) => &subscript.value(),
                            other => &other.view(),
                        };
                        if graph
                            .session
                            .is_builtin_sequence_class(definition.module, *origin)
                            || graph
                                .session
                                .is_collections_storage_base(definition.module, argument)
                            || graph.session.is_known_class(
                                definition.module,
                                argument,
                                ty_python_semantic::types::KnownClass::Super,
                            )
                        {
                            let error = module
                                .diagnostic(&argument, "subclassing this built-in type is unsupported. Store it as a field instead");
                            return Err(error);
                        }
                        return Err(module
                            .diagnostic(&argument, "the base must be a known fixed-layout class"));
                    }
                }
            }
        }
        let mut class = collect_class(
            graph,
            module,
            definition,
            source,
            [base, mixin].map(|parent| parent.map(|id| (id, layouts[id].as_ref().unwrap()))),
            exceptions,
        )?;
        if leading_mixin {
            // The independent root has no ancestors. It precedes the entire storage lineage.
            class.bases.rotate_right(1);
        }
        if exceptions.layouts.contains(&definition) {
            let index = (exceptions.ids[&definition] - exceptions::FIRST_USER_EXCEPTION) as usize;
            let mro = &exceptions.named[index].ancestors;
            if let Some(field) = class
                .fields
                .iter()
                .find(|field| exceptions::inherited_descriptor(&field.name, mro))
            {
                return Err(module.diagnostic(
                    &node,
                    &format!(
                        "a record field cannot store the inherited exception descriptor '{}'",
                        field.name
                    ),
                ));
            }
            if class.static_bindings.iter().any(|(name, binding)| {
                matches!(binding, ClassValue::ExceptionInteger(_))
                    && exceptions::inherited_descriptor(name, mro)
            }) {
                return Err(module.diagnostic(
                    &node,
                    "an integer class variable cannot replace an inherited exception descriptor",
                ));
            }
            if base.is_none() {
                exceptions::install_argument_slot(&mut class, module);
            }
        }
        layouts[id] = Some(class);
        path.pop();
        Ok(())
    }
    let mut layouts: Vec<_> = (0..nodes.len()).map(|_| None).collect();
    let mut path = Vec::new();
    for id in 0..nodes.len() {
        build(id, graph, nodes, ids, exceptions, &mut layouts, &mut path)?;
    }
    Ok(layouts.into_iter().map(Option::unwrap).collect())
}

/// Two parents with identical ancestor lists form a simple diamond. The
/// second may supply new class data and ordinary methods, but no extra
/// receiver storage or constructor. A method replacing a shared ancestor
/// could change the target of super() in the first parent, so decline it.
fn fieldless_sibling(left: &Class, right: &Class) -> bool {
    if left.bases.is_empty()
        || left.bases != right.bases
        || left.storage_base != right.storage_base
        || !right.fields.is_empty()
        || !right.exception_aliases.is_empty()
        || right.custom_eq.is_some()
        || [left, right].iter().any(|class| {
            class.dataclass.is_some()
                || class.enum_members.is_some()
                || class.context_manager
                || class.mapping
                || !class.node().decorator_list().is_empty()
                || !matches!(&class.node().arguments(),
                    Some(args) if args.args().len() == 1 && args.keywords().is_empty())
        })
    {
        return false;
    }
    let available = |name: &str| {
        !left.static_bindings.contains_key(name)
            && !left.fields.iter().any(|field| field.name == name)
            && !left.exception_aliases.contains_key(name)
            && !left.abstract_methods.contains(name)
    };
    right.node().body().iter().all(|stmt| match stmt.classify() {
        ast::StmtKind::FunctionDef(method) => {
            let name = method.name().as_str();
            name != "__init__"
                && method.decorator_list().is_empty()
                && available(name)
                && left.methods.iter().enumerate().all(|(index, earlier)| {
                    earlier.name.as_str() != name || left.method_origins[index] == left.definition
                })
                && !ast::helpers::any_over_body(left.node().body(), |expr| {
                    matches!(expr.classify(), ast::ExprKind::Attribute(attr)
                    if attr.attr().as_str() == name
                    && attr.value().as_call_expr().is_some_and(|call| {
                        call.func().as_name_expr().is_some_and(|n| n.id() == "super")
                    }))
                })
        }
        ast::StmtKind::Assign(assign) => matches!(assign.targets().as_array().map(|nodes|nodes.map(|node|node.classify())), Some([ast::ExprKind::Name(n)])
            if !n.id().starts_with("__")
                && right.static_bindings.contains_key(n.id())
                && !left.concrete_methods.contains(n.id())
                && available(n.id())),
        ast::StmtKind::Expr(expr) => expr.value().is_string_literal_expr(),
        ast::StmtKind::Pass(_) => true,
        _ => false,
    })
}

/// Both branches inherit the same constructor and field prefix. Restrict
/// the branches to descriptors whose C3 order can be resolved without
/// executing a class body or merging independent instance layouts.
fn shared_layout_sibling(graph: &SourceGraph, left: &Class, right: &Class) -> bool {
    left.storage_base.is_some()
        && left.storage_base == right.storage_base
        && left.bases == right.bases
        && [left, right].iter().all(|class| {
            let node = class.node();
            let module = class.definition.module;
            class.dataclass.is_none()
                && class.enum_members.is_none()
                && class.exception_aliases.is_empty()
                && class.custom_eq.is_none()
                && !class.context_manager
                && !class.mapping
                && !class.fixed_slots
                && class.allocation_guard.is_none()
                && class.attribute_delegate.is_none()
                && node.decorator_list().is_empty()
                && matches!(node.arguments(), Some(args) if args.args().len() == 1 && args.keywords().is_empty())
                && node.body().iter().all(|stmt| match stmt.classify() {
                    ast::StmtKind::FunctionDef(method) => {
                        !method.name().starts_with("__")
                            && (method.decorator_list().is_empty()
                             || matches!(method.decorator_list().as_array(), Some([d])
                                if graph.reads_builtin(module, d.expression(), "property")
                                || graph.reads_builtin(module, d.expression(), "staticmethod")))
                    }
                    ast::StmtKind::Expr(expr) => expr.value().is_string_literal_expr(),
                    ast::StmtKind::Pass(_) => true,
                    _ => false,
                })
        })
}

fn plain_mixin_root(graph: &SourceGraph, class: &Class) -> bool {
    let node = class.node();
    node.decorator_list().is_empty()
        && node.type_params().is_none()
        && node.arguments().as_ref().is_none_or(|args| {
            args.keywords().is_empty()
                && (args.args().is_empty()
                    || matches!(args.args().as_array(), Some([base])
                if graph.session.builtin_object_base(class.definition.module, base)))
        })
}

/// A root mixin supplies ordinary methods without declaring receiver storage.
fn method_only_mixin(graph: &SourceGraph, class: &Class) -> bool {
    plain_mixin_root(graph, class)
        && class
            .node()
            .body()
            .iter()
            .all(|stmt| match stmt.classify() {
                ast::StmtKind::FunctionDef(f) => {
                    !f.name().starts_with("__") && f.decorator_list().is_empty()
                }
                ast::StmtKind::Expr(expr) => {
                    matches!(expr.value().classify(), ast::ExprKind::StringLiteral(_))
                }
                ast::StmtKind::Pass(_) => true,
                _ => false,
            })
}

/// A second root may share class data without contributing an instance
/// layout. The caller preserves the original owner and ordinal of each
/// binding. Restrict this to disjoint names and ordinary or static methods,
/// with no constructor, descriptor or cooperative super() dispatch.
fn class_data_mixin(graph: &SourceGraph, left: &Class, right: &Class) -> bool {
    let node = right.node();
    if !right.fields.is_empty()
        || !right.bases.is_empty()
        || right.abc
        || right.dataclass.is_some()
        || right.enum_members.is_some()
        || right.context_manager
        || right.mapping
        || !right.exception_aliases.is_empty()
        || !plain_mixin_root(graph, right)
        || ast::helpers::any_over_body(
            node.body(),
            |expr| matches!(expr.classify(), ast::ExprKind::Name(name) if name.id() == "super"),
        )
    {
        return false;
    }
    let available = |name: &str| {
        !name.starts_with("__")
            && !left.static_bindings.contains_key(name)
            && !left.fields.iter().any(|field| field.name == name)
            && !left.exception_aliases.contains_key(name)
            && !left.abstract_methods.contains(name)
            && !left.concrete_methods.contains(name)
            && !left
                .methods
                .iter()
                .any(|method| method.name.as_str() == name)
    };
    node.body().iter().all(|stmt| match stmt.classify() {
        ast::StmtKind::FunctionDef(method) => {
            available(method.name().as_str())
                // Reachability can remove the method from the lowering table.
                // Its decorator still ran when Python built the class.
                && match method.decorator_list() {
                    items0 if let Some([]) = items0.as_array() => true,
                    items0 if let Some([d]) = items0.as_array() => {
                        graph.reads_builtin(right.definition.module, d.expression(), "staticmethod")
                            && !right.static_bindings.contains_key("staticmethod")
                            && !node.body().iter().any(|stmt| {
                                matches!(stmt.classify(), ast::StmtKind::FunctionDef(f) if f.name().as_str() == "staticmethod")
                            })
                    }
                    _ => false,
                }
        }
        // ClassVar annotations have already been normalized into assignments.
        ast::StmtKind::Assign(assign) => matches!(assign.targets().as_array().map(|nodes|nodes.map(|node|node.classify())), Some([ast::ExprKind::Name(n)])
            if available(n.id())
                && matches!(right.static_bindings.get(n.id()),
                    Some(ClassValue::Runtime { owner, .. }) if *owner == right.definition)),
        ast::StmtKind::Expr(expr) => expr.value().is_string_literal_expr(),
        ast::StmtKind::Pass(_) => true,
        _ => false,
    })
}

/// The fixed layout can reuse disjoint methods, but cannot run a cooperative
/// mixin method against different next bases depending on the receiver.
fn independent_leading_mixin(graph: &SourceGraph, mixin: &Class, storage: &Class) -> bool {
    method_only_mixin(graph, mixin)
        && !ast::helpers::any_over_body(
            mixin.node().body(),
            |expr| matches!(expr.classify(), ast::ExprKind::Name(name) if name.id() == "super"),
        )
        && mixin
            .methods
            .iter()
            .filter(|method| method.name.as_str() != "__init__")
            .all(|method| {
                let name = method.name.as_str();
                !storage
                    .methods
                    .iter()
                    .any(|other| other.name.as_str() == name)
                    && !storage.fields.iter().any(|field| field.name == name)
                    && !storage.static_bindings.contains_key(name)
                    && !storage.exception_aliases.contains_key(name)
            })
}

/// A fixed root may forbid direct construction and otherwise delegate to
/// object.__new__ with the exact subclass. All observable
/// operations in the hook must be accounted for before using native allocation.
pub(super) fn allocation_guard(
    graph: &SourceGraph,
    definition: DefinitionId,
    owner: ast::StmtClassDef<'_>,
    method: ast::StmtFunctionDef<'_>,
) -> Option<AllocationGuard> {
    let module = definition.module;
    let params = method.parameters();
    let [cls] = imre_ast::positional_or_keyword(params).as_array()?;
    if graph.python_optimization() > 0
        || !owner.decorator_list().is_empty()
        || owner.type_params().is_some()
        || method.is_async()
        || !method.decorator_list().is_empty()
        || method.type_params().is_some()
        || method.returns().is_some()
        || cls.annotation().is_some()
        || params.any_positional_only()
        || !params.iter_keyword_only().next().is_none()
        || cls.default().is_some()
        || cls.name().starts_with("__")
        || params.first_vararg()?.annotation().is_some()
        || params.last_kwarg()?.annotation().is_some()
        || graph
            .session
            .needs_mutable_slot(module, owner.name().as_str())
        || owner
            .body()
            .iter()
            .any(|s| matches!(s.classify(), ast::StmtKind::FunctionDef(f) if f.name().as_str() == "__init__"))
    {
        return None;
    }
    let body = match method.body() {
        items0
            if let Some(((ast::StmtKind::Expr(doc),), body)) = items0
                .split_first_chunk()
                .map(|([node0], tail)| ((node0.classify(),), tail))
                && doc.value().is_string_literal_expr() =>
        {
            body
        }
        body => body,
    };
    let Some([ast::StmtKind::Assert(guard), ast::StmtKind::Return(result)]) = body
        .as_array()
        .map(|nodes| nodes.map(|node| node.classify()))
    else {
        return None;
    };
    let ast::ExprKind::Compare(test) = guard.test().classify() else {
        return None;
    };
    let Some((ast::ExprKind::Name(left), root)) = test
        .operands()
        .as_array()
        .map(|[node0, node1]| (node0.classify(), node1))
    else {
        return None;
    };
    let ast::ExprKind::StringLiteral(text) = (guard.msg()?).classify() else {
        return None;
    };
    let message = text.value().to_str();
    let call = result.value()?.as_call_expr()?;
    let allocator = call.func().as_attribute_expr()?;
    if !matches!(test.ops().as_array(), Some([ast::CmpOp::IsNot]))
        || left.id() != cls.name().as_str()
        || root.as_name_expr()?.id() != owner.name().as_str()
        || graph.resolve(module, root) != Some(Binding::Definition(definition))
        || message.contains(char::REPLACEMENT_CHARACTER)
        || allocator.attr().as_str() != "__new__"
        || !graph.reads_builtin(module, allocator.value(), "object")
        || !call.arguments().keywords().is_empty()
        || !matches!(call.arguments().args().as_array().map(|nodes|nodes.map(|node|node.classify())), Some([ast::ExprKind::Name(arg)])
            if arg.id() == cls.name().as_str())
    {
        return None;
    }
    Some(AllocationGuard {
        receiver: cls.name().to_string(),
        message: message.to_owned(),
    })
}

/// A missing attribute can be forwarded to a field or the result of one
/// ordinary instance call. The latter must run at each missing lookup.
pub(crate) fn attribute_delegate<'a>(
    graph: &SourceGraph,
    module: usize,
    method: ast::StmtFunctionDef<'a>,
) -> Option<AttributeDelegate<&'a str>> {
    let params = method.parameters();
    let mut positional = params.iter_positionals();
    let receiver = positional.next()?;
    let key = positional.next()?;
    let Some([ast::StmtKind::Return(ret)]) = method
        .body()
        .as_array()
        .map(|nodes| nodes.map(|node| node.classify()))
    else {
        return None;
    };
    let call = ret.value()?.as_call_expr()?;
    let Some((target, ast::ExprKind::Name(name))) = call
        .arguments()
        .args()
        .as_array()
        .map(|[node0, node1]| (node0, node1.classify()))
    else {
        return None;
    };
    if params.len() != 2
        || receiver.default().is_some()
        || key.default().is_some()
        || receiver.annotation().is_some()
        || key
            .annotation()
            .is_some_and(|annotation| !graph.reads_builtin(module, annotation, "str"))
        || method.returns().is_some_and(|ret| {
            graph.resolve_type(module, ret) != Some(Binding::Intrinsic(Intrinsic::Any))
        })
        || method.type_params().is_some()
        || method.is_async()
        || !method.decorator_list().is_empty()
        || !call.arguments().keywords().is_empty()
        || name.id() != key.name().as_str()
        || !graph.reads_builtin(module, call.func(), "getattr")
    {
        return None;
    }
    let receiver = receiver.name().as_str();
    if let Some(factory) = target.as_call_expr() {
        if !factory.arguments().is_empty() {
            return None;
        }
        let name = receiver_field(factory.func(), receiver)?;
        Some(AttributeDelegate::Method(name.to_owned()))
    } else {
        receiver_field(target, receiver).map(AttributeDelegate::Field)
    }
}

/// A variadic forwarding method binds exactly one receiver and passes
/// both packs unchanged to the same descriptor on the direct parent.
/// Reuse the inherited signature and retain the warning at the call site.
pub(super) fn deprecated_forward(
    graph: &SourceGraph,
    module: usize,
    class: ast::StmtClassDef<'_>,
    bindings: &HashSet<String>,
    method: ast::StmtFunctionDef<'_>,
    base: &Class<'_>,
) -> Option<String> {
    let name = method.name().as_str();
    let init = name == "__init__";
    let params = method.parameters();
    let [receiver] = imre_ast::positional_or_keyword(params).as_array()?;
    let args = params.first_vararg()?;
    let kwargs = params.last_kwarg()?;
    if method.is_async()
        || method.type_params().is_some()
        || params.any_positional_only()
        || !params.iter_keyword_only().next().is_none()
        || receiver.default().is_some()
        || args.annotation().is_some()
        || kwargs.annotation().is_some()
        || base.deprecated_forwards.contains_key(name)
        || base.abstract_methods.contains(name)
        || (!init && name.starts_with("__"))
    {
        return None;
    }
    let parent = base.methods.iter().position(|m| m.name.as_str() == name)?;
    let kind = if init {
        MethodKind::Instance
    } else {
        MethodKind::Class
    };
    let original = &base.methods[parent].node().parameters();
    if base.method_kinds[parent] != kind
        || original.any_positional_only()
        || original
            .iter_positional_or_keyword()
            .next()?
            .name()
            .as_str()
            != receiver.name().as_str()
    {
        return None;
    }
    let eager = |expr: ast::Expr<'_>| {
        expr.as_name_expr()
            .is_some_and(|n| !bindings.contains(n.id()))
    };
    let (deprecated, outer) = method.decorator_list().split_last()?;
    match outer {
        items0
            if let Some([]) = items0.as_array()
                && init => {}
        items0
            if let Some([d]) = items0.as_array()
                && !init
                && eager(d.expression())
                && graph.reads_builtin(module, d.expression(), "classmethod") => {}
        items0
            if let Some([o, d]) = items0.as_array()
                && !init
                && eager(o.expression())
                && graph.resolve(module, o.expression())
                    == Some(Binding::Intrinsic(Intrinsic::Override))
                && eager(d.expression())
                && graph.reads_builtin(module, d.expression(), "classmethod") => {}
        _ => return None,
    }
    let factory = deprecated.expression().as_call_expr()?;
    let Some([ast::ExprKind::StringLiteral(message)]) = factory
        .arguments()
        .args()
        .as_array()
        .map(|nodes| nodes.map(|node| node.classify()))
    else {
        return None;
    };
    if !factory.arguments().keywords().is_empty()
        || !eager(factory.func())
        || graph.resolve(module, factory.func())
            != Some(Binding::Intrinsic(Intrinsic::Declaration(
                "warnings.deprecated",
            )))
    {
        return None;
    }
    let body = match method.body() {
        items0
            if let Some(((ast::StmtKind::Expr(doc),), rest)) = items0
                .split_first_chunk()
                .map(|([node0], tail)| ((node0.classify(),), tail))
                && doc.value().is_string_literal_expr() =>
        {
            rest
        }
        body => body,
    };
    let call = match body {
        items0
            if let Some([ast::StmtKind::Expr(e)]) = items0
                .as_array()
                .map(|nodes| nodes.map(|node| node.classify()))
                && init =>
        {
            e.value().as_call_expr()?
        }
        items0
            if let Some([ast::StmtKind::Return(ret)]) = items0
                .as_array()
                .map(|nodes| nodes.map(|node| node.classify()))
                && !init =>
        {
            ret.value()?.as_call_expr()?
        }
        _ => return None,
    };
    let (member, proxy) = super_method(call)?;
    let Some([ast::ExprKind::Starred(pos)]) = call
        .arguments()
        .args()
        .as_array()
        .map(|nodes| nodes.map(|node| node.classify()))
    else {
        return None;
    };
    let [kw] = call.arguments().keywords().as_array()?;
    if member.attr().as_str() != name
        || !graph.reads_builtin(module, proxy, "super")
        || graph.session.class_cell(module, &proxy) != Some(class.range())
        || pos.value().as_name_expr()?.id() != args.name().id()
        || kw.arg().is_some()
        || kw.value().as_name_expr()?.id() != kwargs.name().id()
    {
        return None;
    }
    crate::frontend::check_string(message, &graph.modules[module].source).ok()?;
    Some(message.value().to_str().to_owned())
}

/// A dependency snapshot can prove that construction stops before the
/// first store. Keep the actual reads, assertion and raise so initialization
/// order, argument effects and the identity of the exception are preserved.
/// Dead stores must not reserve slots inherited by other classes.
pub(super) fn trim_failed_init(graph: &SourceGraph, module: usize, init: &mut MethodSource) {
    use crate::analysis::NameLookup;
    use crate::modules::{AbsentValue, ModuleSnapshot};

    if !graph.reachable_only() || init.node().is_async() || !init.node().decorator_list().is_empty()
    {
        return;
    }
    let start = usize::from(
        matches!(init.node().body().first().map(|s|s.classify()), Some(ast::StmtKind::Expr(s)) if s.value().is_string_literal_expr()),
    );
    let Some(ast::StmtKind::If(branch)) = init.node().body().get(start).map(|s| s.classify())
    else {
        return;
    };
    if init.node().body().len() <= start + 1 || !branch.elif_else_clauses().is_empty() {
        return;
    }
    let absent = |expr: ast::Expr<'_>| {
        let name = expr.as_name_expr()?;
        if graph.name_lookup(module, expr, name.id()) != Some(NameLookup::Global) {
            return None;
        }
        let Binding::MemberValue(id, member) = graph.resolve(module, expr)? else {
            return None;
        };
        let source = &graph.modules[id.module];
        let ModuleSnapshot::Absent { values, .. } = source.snapshots.get(&id.statement)? else {
            return None;
        };
        if source.rebound_values.contains(&id.statement) {
            return None;
        }
        values.get(member)
    };
    let holds = |expr: ast::Expr<'_>| {
        let Some((value, present)) = expr
            .as_compare_expr()
            .and_then(|c| crate::narrowing::none_identity(c, true))
        else {
            return false;
        };
        matches!(
            (absent(value), present),
            (Some(AbsentValue::None), false) | (Some(AbsentValue::Error(_)), true)
        )
    };
    let raise = match branch.body() {
        items0
            if let Some([ast::StmtKind::Raise(raise)]) = items0
                .as_array()
                .map(|nodes| nodes.map(|node| node.classify())) =>
        {
            raise
        }
        items0
            if let Some([ast::StmtKind::Assert(check), ast::StmtKind::Raise(raise)]) = items0
                .as_array()
                .map(|nodes| nodes.map(|node| node.classify()))
                && holds(check.test()) =>
        {
            raise
        }
        _ => return,
    };
    if holds(branch.test())
        && raise.cause().is_none()
        && matches!(raise.exc().and_then(absent), Some(AbsentValue::Error(_)))
        && !imre_ast::code_flags::is_generator(init.node().body())
    {
        // The diagnostic expression is lazy and cannot run on this path.
        // Preserve every other assertion, including nested ones.
        use ast::AstNode;
        let discard = branch.body().first().and_then(|s| {
            let check = s.as_assert_stmt()?;
            let items = check.msg()?.as_tuple_expr()?;
            items
                .elts()
                .iter()
                .all(|item| absent(item).is_some())
                .then_some(s.node_id())
        });
        struct Trim(Option<ast::AstNodeId<ast::kind::Stmt>>);
        impl ast::Rewriter for Trim {
            fn replace_stmt(
                &mut self,
                b: &mut ast::Builder,
                s: ast::Stmt<'_>,
            ) -> Option<ast::BuildId<ast::kind::Stmt>> {
                if self.0 != Some(s.node_id()) {
                    return None;
                }
                let assertion = s.as_assert_stmt()?;
                let test = b.copy_node(assertion.test());
                Some(
                    b.add(ast::build::StmtAssert {
                        range: s.range(),
                        test,
                        msg: None,
                    })
                    .into(),
                )
            }
        }
        let mut trim = Trim(discard);
        init.rewrite_body(|b, body| {
            b.map_list(body.slice(..=start), |b, s| b.rewrite_node(s, &mut trim))
        });
    }
}

/// In an ordinary initializer the two spellings have the same receiver and
/// MRO origin only when both argument reads are the original bindings.
/// Retain all initializer operands and the original indexed builtin use.
pub(super) fn normalize_super(
    graph: &SourceGraph,
    definition: DefinitionId,
    class: ast::StmtClassDef<'_>,
    init: &mut MethodSource,
) {
    let module = definition.module;
    let Some(receiver) = init.node().parameters().first_non_variadic() else {
        return;
    };
    let Some(index) = init.node().body().iter().position(|stmt| {
        let ast::StmtKind::Expr(expr) = stmt.classify() else {
            return false;
        };
        let Some(method) = expr
            .value()
            .as_call_expr()
            .and_then(|call| call.func().as_attribute_expr())
        else {
            return false;
        };
        let Some(proxy) = method.value().as_call_expr() else {
            return false;
        };
        let Some([owner, this]) = proxy.arguments().args().as_array() else {
            return false;
        };
        method.attr().as_str() == "__init__"
            && proxy.arguments().keywords().is_empty()
            && owner
                .as_name_expr()
                .is_some_and(|n| n.id() == class.name().as_str())
            && this
                .as_name_expr()
                .is_some_and(|n| n.id() == receiver.name().as_str())
            && graph.reads_builtin(module, proxy.func(), "super")
            && graph.session.class_cell(module, &proxy.func()) == Some(class.range())
            && graph.resolve(module, owner) == Some(Binding::Definition(definition))
            && graph.session.reads_parameter(module, this)
    }) else {
        return;
    };
    use ast::AstNode;
    let Some(proxy) = init
        .node()
        .body()
        .at(index)
        .as_expr_stmt()
        .and_then(|stmt| stmt.value().as_call_expr())
        .and_then(|call| call.func().as_attribute_expr())
        .map(|attr| attr.value().node_id())
    else {
        return;
    };
    struct ZeroArgs(ast::AstNodeId<ast::kind::Expr>);
    impl ast::Rewriter for ZeroArgs {
        fn replace_expr(
            &mut self,
            b: &mut ast::Builder,
            expr: ast::Expr<'_>,
        ) -> Option<ast::BuildId<ast::kind::Expr>> {
            if expr.node_id() != self.0 {
                return None;
            }
            let call = expr.as_call_expr()?;
            let func = b.copy_node(call.func());
            let arguments = b.add(ast::build::Arguments {
                range: call.arguments().range(),
                args: Default::default(),
                keywords: Default::default(),
            });
            Some(
                b.add(ast::build::ExprCall {
                    range: expr.range(),
                    func,
                    arguments,
                })
                .into(),
            )
        }
    }
    let mut rewrite = ZeroArgs(proxy);
    init.rewrite_body(|b, body| b.map_list(body, |b, s| b.rewrite_node(s, &mut rewrite)));
}

/// Return the member and the name whose binding must be the builtin `super`.
pub(crate) fn super_method(
    call: ast::ExprCall<'_>,
) -> Option<(ast::ExprAttribute<'_>, ast::Expr<'_>)> {
    let method = call.func().as_attribute_expr()?;
    let proxy = method.value().as_call_expr()?;
    (proxy.arguments().is_empty() && proxy.func().as_name_expr()?.id() == "super")
        .then_some((method, proxy.func()))
}

/// Forwarding plans can replace this call before ordinary method lowering.
pub(crate) fn resolved_super_init(
    graph: &SourceGraph,
    module: usize,
    call: ast::ExprCall<'_>,
) -> bool {
    super_method(call).is_some_and(|(method, name)| {
        method.attr().as_str() == "__init__"
            && graph.reads_builtin(module, name, "super")
            && graph.session.class_cell(module, &name).is_some()
    })
}

pub(crate) fn super_init(call: ast::ExprCall<'_>) -> bool {
    super_method(call).is_some_and(|(method, _)| method.attr().as_str() == "__init__")
}

/// Resolve an explicit initializer on the lexical parent and the current receiver.
pub(crate) fn direct_base_init(
    graph: &SourceGraph,
    module: usize,
    parent: DefinitionId,
    initializer: ast::StmtFunctionDef<'_>,
    call: ast::ExprCall<'_>,
) -> bool {
    let Some(method) = call.func().as_attribute_expr() else {
        return false;
    };
    let Some(receiver) = initializer.parameters().iter_non_variadic().next() else {
        return false;
    };
    if method.attr().as_str() != "__init__"
        || !matches!(call.arguments().args().first().map(|node|node.classify()), Some(ast::ExprKind::Name(n)) if n.id() == receiver.name().as_str())
        || graph.resolve(module, method.value()) != Some(Binding::Definition(parent))
    {
        return false;
    }
    let mut root = method.value();
    while let ast::ExprKind::Attribute(attr) = root.classify() {
        root = attr.value();
    }
    let Some(root) = root.as_name_expr() else {
        return false;
    };
    // A parameter or local variable with the same spelling takes precedence over the module binding.
    !initializer
        .parameters()
        .iter()
        .any(|p| p.name() == root.id())
        && !initializer.body().iter().any(|stmt| {
            let rebinds = |expr: ast::Expr<'_>| matches!(expr.classify(), ast::ExprKind::Name(n) if n.id() == root.id() && n.ctx() != ast::ExprContext::Load);
            if let Some((targets, rhs)) = initializer_assignment(initializer, stmt) {
                targets.iter().chain([rhs]).any(|expr| ast::helpers::any_over_expr(expr, rebinds))
            } else {
                ast::helpers::any_over_stmt(stmt, rebinds)
            }
        })
}

/// Compare only bare annotations on the existing field. A subclass may
/// describe more specific items in a list or tuple. Never use that hint
/// to narrow a load, relabel a mutable list, or replace the parent's type.
fn describes_items(
    graph: &SourceGraph,
    parent: usize,
    before: ast::Expr<'_>,
    child: usize,
    after: ast::Expr<'_>,
    depth: usize,
) -> bool {
    if depth >= 16 {
        return false;
    }
    let nested =
        |a: ast::Expr<'_>, b: ast::Expr<'_>| describes_items(graph, parent, a, child, b, depth + 1);
    if let (ast::ExprKind::Subscript(a), ast::ExprKind::Subscript(b)) =
        (before.classify(), after.classify())
    {
        if graph.reads_builtin(parent, a.value(), "list")
            && graph.reads_builtin(child, b.value(), "list")
        {
            return nested(a.slice(), b.slice());
        }
        if graph.reads_builtin(parent, a.value(), "tuple")
            && graph.reads_builtin(child, b.value(), "tuple")
        {
            if let (ast::ExprKind::Tuple(x), ast::ExprKind::Tuple(y)) =
                (a.slice().classify(), b.slice().classify())
            {
                return x.elts().len() == y.elts().len()
                    && x.elts().iter().zip(y.elts()).all(|(a, b)| nested(a, b));
            }
            return nested(a.slice(), b.slice());
        }
        return false;
    }
    if depth == 0 || !before.is_name_expr() || !after.is_name_expr() {
        return false;
    }
    if ["int", "bool", "float", "str", "bytes"].iter().any(|name| {
        graph.reads_builtin(parent, before, name) && graph.reads_builtin(child, after, name)
    }) {
        return true;
    }
    let (Some(Binding::Definition(expected)), Some(Binding::Definition(mut current))) =
        (graph.resolve(parent, before), graph.resolve(child, after))
    else {
        return false;
    };
    for _ in 0..64 {
        let ast::StmtKind::ClassDef(class) = graph.modules[current.module]
            .parsed
            .suite()
            .at(current.statement)
            .classify()
        else {
            return false;
        };
        if !class.decorator_list().is_empty() || class.type_params().is_some() {
            return false;
        }
        if current == expected {
            return true;
        }
        let Some(args) = &class.arguments() else {
            return false;
        };
        let Some([base]) = args.args().as_array() else {
            return false;
        };
        let Some(Binding::Definition(next)) = graph.resolve(current.module, base) else {
            return false;
        };
        if !args.keywords().is_empty() || !base.is_name_expr() {
            return false;
        }
        current = next;
    }
    false
}

/// A bare restatement does not allocate a second slot or replace its origin.
/// Keep the parent's storage even when the child omits the optional arm.
/// A write through a parent reference can still put None in the slot.
pub(super) fn same_annotation(
    graph: &SourceGraph,
    owner: usize,
    old: &Field,
    new: ast::StmtAnnAssign<'_>,
) -> bool {
    let FieldType::Annotation(previous) = &old.ty else {
        return false;
    };
    let previous = previous.node();
    if old.weak_proxy || old.default.is_some() || !new.simple() || new.value().is_some() {
        return false;
    }
    let source = &graph.modules[owner].source;
    if previous.range().is_empty() {
        return false;
    }
    if describes_items(graph, old.module, previous, owner, new.annotation(), 0) {
        return true;
    }
    if old.module != owner {
        return false;
    }
    if source[previous.range()] != source[new.annotation().range()] {
        let ast::ExprKind::BinOp(union) = previous.classify() else {
            return false;
        };
        let member = match (union.left().classify(), union.right().classify()) {
            (ast::ExprKind::NoneLiteral(_), value) | (value, ast::ExprKind::NoneLiteral(_)) => {
                value
            }
            _ => return false,
        };
        let child = &new.annotation();
        if union.op() != ast::Operator::BitOr
            || source[member.range()] != source[child.range()]
            || !matches!(
                child.classify(),
                ast::ExprKind::Name(_) | ast::ExprKind::Attribute(_)
            )
        {
            return false;
        }
        // A postponed name may be bound only under TYPE_CHECKING.
        if let Some(name) = child.as_name_expr()
            && graph.reads_builtin(owner, member.view(), name.id())
            && graph.reads_builtin(owner, *child, name.id())
        {
            return true;
        }
        let binding = graph.resolve_type(owner, member.view());
        return matches!(
            binding,
            Some(Binding::Definition(_) | Binding::Intrinsic(_))
        ) && graph.resolve_type(owner, *child) == binding;
    }
    let stable = |annotation: ast::Expr<'_>| {
        !ast::helpers::any_over_expr(annotation, |expr| match expr.classify() {
            ast::ExprKind::Name(n) => {
                !graph.reads_builtin(owner, expr, n.id())
                    && !matches!(
                        graph.resolve(owner, expr),
                        Some(
                            Binding::Module(_)
                                | Binding::IntrinsicModule(_)
                                | Binding::Intrinsic(_)
                                | Binding::Definition(_)
                        )
                    )
            }
            ast::ExprKind::Attribute(_)
            | ast::ExprKind::Subscript(_)
            | ast::ExprKind::List(_)
            | ast::ExprKind::Tuple(_)
            | ast::ExprKind::NoneLiteral(_)
            | ast::ExprKind::EllipsisLiteral(_) => false,
            ast::ExprKind::BinOp(b) => b.op() != ast::Operator::BitOr,
            _ => true,
        })
    };
    stable(previous) && stable(new.annotation())
}

/// Fold a constructor attribute annotation into the fixed layout. Python does not
/// evaluate this annotation, so the checked method subsequently performs a normal store.
pub(super) fn annotated_fields(
    graph: &SourceGraph,
    module: usize,
    init: ast::StmtFunctionDef<'_>,
    fields: &mut Vec<Field>,
) {
    let Some(receiver) = init.parameters().iter_non_variadic().next() else {
        return;
    };
    let params = init
        .parameters()
        .iter_non_variadic()
        .map(|p| (p.name().as_str(), p.annotation()))
        .collect::<HashMap<_, _>>();
    let locals = crate::narrowing::assigned_names(init.body());
    for statement in init.body() {
        let Some((target, value)) = imre_ast::single_assignment(statement) else {
            continue;
        };
        let Some(name) = receiver_field(target, receiver.name().as_str()) else {
            continue;
        };
        let annotation = statement.as_ann_assign_stmt().map(|a| a.annotation());
        let proxy_arg = if let ast::ExprKind::Call(call) = value.classify()
            && graph.resolve(module, call.func()) == Some(Binding::Intrinsic(Intrinsic::WeakProxy))
        {
            let mut root = call.func();
            while let ast::ExprKind::Attribute(attr) = root.classify() {
                root = attr.value();
            }
            root.as_name_expr()
                .filter(|n| !params.contains_key(n.id()) && !locals.contains(n.id()))
                .and_then(|_| call.arguments().args().first())
        } else {
            None
        };
        if let Some(field) = fields.iter_mut().find(|f| f.name == name) {
            field.weak_proxy |= proxy_arg.is_some();
        } else if let Some(annotation) = annotation.or_else(|| {
            let name = proxy_arg?.as_name_expr()?.id();
            params.get(name).copied().flatten()
        }) {
            fields.push(Field {
                module,
                name: name.to_owned(),
                ty: FieldType::capture(&graph.modules[module], annotation),
                weak_proxy: proxy_arg.is_some(),
                default: None,
                kw_only: false,
                repr: true,
                compare: true,
            });
        }
    }
}

/// Reserve explicitly annotated slots that are written by a later hook.
/// This supplies a layout only. The initializer checker still has to prove
/// that the hook initializes the slot exactly once, including in overrides.
pub(super) fn hook_annotations(
    graph: &SourceGraph,
    module: usize,
    init: ast::StmtFunctionDef<'_>,
    methods: &[ClassMethod],
    fields: &mut Vec<Field>,
) {
    let Some(receiver) = init.parameters().iter_non_variadic().next() else {
        return;
    };
    let receiver = receiver.name().as_str();
    for (index, stmt) in init.body().iter().enumerate() {
        let ast::StmtKind::AnnAssign(field) = stmt.classify() else {
            continue;
        };
        let Some(name) = receiver_field(field.target(), receiver) else {
            continue;
        };
        if field.value().is_some() || fields.iter().any(|f| f.name == name) {
            continue;
        }
        let assigned = init
            .body()
            .slice(index + 1..)
            .iter()
            .filter_map(|s| init_hooks::called_method(s, receiver))
            .filter(|&method| method != "__init__")
            .filter_map(|method| methods.iter().find(|m| m.name.as_str() == method))
            .any(|method| {
                let Some(this) = method.node().parameters().iter_non_variadic().next() else {
                    return false;
                };
                method.node().body().iter().any(|s| {
                    matches!(imre_ast::single_assignment(s), Some((target, _))
                        if receiver_field(target, this.name().as_str()) == Some(name))
                })
            });
        if assigned {
            fields.push(Field {
                module,
                name: name.to_owned(),
                ty: FieldType::capture(&graph.modules[module], field.annotation()),
                weak_proxy: false,
                default: None,
                kw_only: false,
                repr: true,
                compare: true,
            });
        }
    }
}

/// A deferred annotation is not a store. Track only plain class-scope
/// declarations without a default or any matching attribute target.
/// Match conservatively by attribute name so a receiver alias or an
/// unselected method cannot hide a write from the initializer proof.
pub(super) fn unwritten_annotations(
    node: ast::StmtClassDef<'_>,
    fields: &[Field],
) -> HashSet<String> {
    let mut candidates: HashSet<_> = node
        .body()
        .iter()
        .filter_map(|stmt| {
            let ast::StmtKind::AnnAssign(field) = stmt.classify() else {
                return None;
            };
            let name = field.target().as_name_expr()?.id();
            (field.simple() && field.value().is_none() && !name.starts_with("__")).then_some(name)
        })
        .collect();
    if candidates.is_empty() {
        return HashSet::new();
    }
    struct Stores<'b, 'n>(&'b mut HashSet<&'n str>);
    impl<'a> Visitor<'a> for Stores<'_, '_> {
        fn visit_expr(&mut self, e: ast::Expr<'a>) {
            if let ast::ExprKind::Attribute(a) = e.classify()
                && a.ctx() != ast::ExprContext::Load
            {
                self.0.remove(a.attr().as_str());
            }
            if !self.0.is_empty() {
                walk_expr(self, e.classify());
            }
        }
    }
    Stores(&mut candidates).visit_body(node.body());
    fields
        .iter()
        .filter(|f| {
            candidates.contains(f.name.as_str())
                && matches!(f.ty, FieldType::Annotation(_))
                && f.default.is_none()
                && !f.weak_proxy
        })
        .map(|f| f.name.clone())
        .collect()
}

/// For an ordinary root layout, an unconditional fixed unpacking can
/// introduce fields alongside annotations. Reserve each distinct target
/// at its own source range. Never infer a tuple component from the entire
/// RHS, or assume that a loop executes. The constructor pass below still
/// has to prove the call, the write set and initialization on every exit.
pub(super) fn unpacked_fields(
    module: usize,
    init: ast::StmtFunctionDef<'_>,
    methods: &[ClassMethod],
    bindings: &HashSet<String>,
    fields: &mut Vec<Field>,
) {
    let Some(receiver) = init.parameters().iter_non_variadic().next() else {
        return;
    };
    let mut reserve = |method: ast::StmtFunctionDef<'_>, stmt: ast::Stmt<'_>| {
        let Some(owner) = method.parameters().iter_non_variadic().next() else {
            return;
        };
        let Some((target, _)) = initializer_slot(method, stmt) else {
            return;
        };
        if !matches!(
            target.classify(),
            ast::ExprKind::Tuple(_) | ast::ExprKind::List(_)
        ) || ast::helpers::any_over_expr(target, |e| {
            matches!(e.classify(), ast::ExprKind::Starred(_))
        }) {
            return;
        }
        let mut targets = Vec::new();
        initializer_targets(target, &mut targets);
        for target in targets {
            let Some(name) = receiver_field(target, owner.name().as_str()) else {
                continue;
            };
            if name.starts_with("__")
                || bindings.contains(name)
                || fields.iter().any(|field| field.name == name)
            {
                continue;
            }
            fields.push(Field {
                module,
                name: name.to_owned(),
                ty: FieldType::InitialStore(target.range()),
                weak_proxy: false,
                default: None,
                kw_only: false,
                repr: true,
                compare: true,
            });
        }
    };
    for stmt in init.body() {
        reserve(init, stmt);
        if let Some(name) = init_hooks::called_method(stmt, receiver.name().as_str())
            && !name.starts_with("__")
            && let Some(method) = methods.iter().find(|m| m.name.as_str() == name)
            && method.node().decorator_list().is_empty()
            && !method.node().is_async()
            && method.node().parameters().len() == 1
            && !imre_ast::code_flags::is_generator(method.node().body())
        {
            for step in method.node().body() {
                reserve(method.node(), step);
            }
        }
    }
}

/// Reserve only literal slot names with a direct store in an initializer
/// branch. This introduces a type constraint, never a presence fact. The
/// initializer checker still joins all continuing arms and validates reads.
pub(super) fn branch_slots(
    graph: &SourceGraph,
    module: usize,
    init: ast::StmtFunctionDef<'_>,
    slots: &[String],
    fields: &mut Vec<Field>,
) {
    fn visit(
        graph: &SourceGraph,
        module: usize,
        receiver: &str,
        slots: &[String],
        fields: &mut Vec<Field>,
        branch: ast::StmtIf<'_>,
    ) {
        for stmt in branch.body().iter().chain(
            branch
                .elif_else_clauses()
                .iter()
                .flat_map(|arm| arm.body().iter()),
        ) {
            if let ast::StmtKind::If(nested) = stmt.classify() {
                visit(graph, module, receiver, slots, fields, nested);
                continue;
            }
            let Some((target, _)) = imre_ast::single_assignment(stmt) else {
                continue;
            };
            let Some(name) = receiver_field(target, receiver) else {
                continue;
            };
            if !slots.iter().any(|s| s == name) || fields.iter().any(|f| f.name == name) {
                continue;
            }
            let ty = stmt
                .as_ann_assign_stmt()
                .map(|a| FieldType::capture(&graph.modules[module], a.annotation()))
                .unwrap_or(FieldType::InitialStore(target.range()));
            fields.push(Field {
                module,
                name: name.to_owned(),
                ty,
                weak_proxy: false,
                default: None,
                kw_only: false,
                repr: true,
                compare: true,
            });
        }
    }
    let Some(first) = init.parameters().iter_non_variadic().next() else {
        return;
    };
    for stmt in init.body() {
        if let ast::StmtKind::If(branch) = stmt.classify() {
            visit(graph, module, first.name().as_str(), slots, fields, branch);
        }
    }
}

/// Reserve straight-line stores before checking bodies. Known annotations supply
/// literal context, while other slots wait for their exact initializer operand.
pub(super) fn reserve_fields(
    graph: &SourceGraph,
    module: usize,
    init: ast::StmtFunctionDef<'_>,
    fields: &mut Vec<Field>,
) {
    let Some(receiver) = init.parameters().iter_non_variadic().next() else {
        return;
    };
    let receiver = receiver.name().as_str();
    let params = init
        .parameters()
        .iter_non_variadic()
        .filter_map(|p| Some((p.name().as_str(), p.annotation()?)))
        .collect::<HashMap<_, _>>();
    for stmt in init.body() {
        let ast::StmtKind::Assign(assign) = stmt.classify() else {
            continue;
        };
        let target = match assign.targets() {
            items0
                if let Some([ast::ExprKind::Attribute(target)]) = items0
                    .as_array()
                    .map(|nodes| nodes.map(|node| node.classify())) =>
            {
                target
            }
            // Python evaluates one RHS and then stores the field and local in
            // order. The initializer validator already checks both targets.
            items0
                if let Some([ast::ExprKind::Attribute(target), ast::ExprKind::Name(local)]) =
                    items0
                        .as_array()
                        .map(|nodes| nodes.map(|node| node.classify()))
                    && local.id() != receiver =>
            {
                target
            }
            _ => continue,
        };
        if !matches!(target.value().classify(), ast::ExprKind::Name(name) if name.id() == receiver)
            || fields
                .iter()
                .any(|field| field.name == target.attr().as_str())
        {
            continue;
        }
        let ty = assign
            .value()
            .as_name_expr()
            .and_then(|name| params.get(name.id()))
            .copied()
            .map(|ty| FieldType::capture(&graph.modules[module], ty))
            .unwrap_or(FieldType::InitialStore(target.range()));
        fields.push(Field {
            module,
            name: target.attr().to_string(),
            ty,
            weak_proxy: false,
            default: None,
            kw_only: false,
            repr: true,
            compare: true,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn constructor_float_expressions_and_chained_local_keep_fixed_fields() {
        let source = r#"class Coordinate:
    def __init__(self, count: int):
        self.x = raw = float(count)
        self.y = raw * 3
    def total(self) -> float:
        return self.x + self.y
print(Coordinate(2).total())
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
        let fixed = crate::checked_lower(&mut SourceGraph::single(source).unwrap()).unwrap();
        assert_eq!(fixed.ir.0.class_fields[0], [Type::Float, Type::Float]);
        let llvm = crate::compile(source, &crate::CompileOptions::default()).unwrap();
        assert!(!llvm.lines().any(|line| {
            line.contains("call ") && (line.contains("@imre_dyn_") || line.contains("@imre_boxed_"))
        }));
    }

    #[test]
    fn unresolved_field_keeps_its_declaring_store_in_subclasses() {
        let source = "class Base:\n    def __init__(self, arg): self.key = len(arg)\nclass Child(Base): pass\n";
        let graph = SourceGraph::single(source).unwrap();
        let classes = Classes::collect(&graph).unwrap();
        for class in &classes.definitions {
            let [field] = class.fields.as_slice() else {
                panic!("missing key")
            };
            let FieldType::InitialStore(range) = field.ty else {
                panic!("expected deferred field")
            };
            assert_eq!(&source[range], "self.key");
        }
    }

    #[test]
    fn unsupported_layouts_fail_at_the_declaration() {
        for (source, expected) in [
            (
                "from enum import Enum\nclass Mixed(Enum):\n    count = 0\n    label = 'a'\n",
                "mixed integer and string Enum payloads",
            ),
            (
                "from dataclasses import dataclass\nclass Open:\n    def __init__(self, value): self.value = value\n@dataclass\nclass Child(Open): pass\n",
                "dataclass fields require an explicit annotation",
            ),
            (
                "class Shadow:\n    def __init__(self, value): self.read = value\n    def read(self): pass\n",
                "shadow a method",
            ),
            (
                "class Stream:\n    async def __aiter__(self): yield 1\n",
                "__aiter__",
            ),
            ("class Outer:\n    class Inner: pass\n", "module scope"),
            (
                "class Bad:\n    def set(self, v: int): pass\n    item = property(None, set)\n",
                "getter",
            ),
            (
                "class BadError(Exception):\n    def arbitrary(self): pass\n",
                "fixed initializer",
            ),
        ] {
            let graph = SourceGraph::single(source).unwrap();
            let message = Classes::collect(&graph)
                .err()
                .unwrap_or_else(|| panic!("unexpectedly accepted {source}"))
                .to_string();
            assert!(message.contains(expected), "{message}");
        }
    }

    #[test]
    fn property_uses_its_original_instance_method() {
        let graph = SourceGraph::single(
            r#"class Fixed:
    def __init__(self, value: int): self.stored = value
    def get(self) -> int: return self.stored
    item = property(get)

class Child(Fixed):
    def get(self) -> int: return 23
"#,
        )
        .unwrap();
        let classes = Classes::collect(&graph).unwrap();
        let id = |statement| DefinitionId {
            module: graph.entry,
            statement,
        };
        let fixed = &classes.definitions[classes.ids[&id(0)]];
        let child = &classes.definitions[classes.ids[&id(1)]];
        let method = |class: &super::Class, name: &str| {
            class
                .methods
                .iter()
                .position(|method| method.name.as_str() == name)
                .unwrap()
        };
        let get = &fixed.methods[method(fixed, "get")].function;
        let property = &fixed.methods[method(fixed, "item")].function;
        let inherited = &child.methods[method(child, "item")].function;
        let source = &graph.modules[fixed.definition.module]
            .parsed
            .syntax()
            .body()
            .at(fixed.definition.statement);
        let original = source
            .as_class_def_stmt()
            .unwrap()
            .body()
            .at(1)
            .as_function_def_stmt()
            .unwrap();
        assert!(ruff_python_ast::AstNode::is_same_node(get.node(), original));
        assert!(ruff_python_ast::AstNode::is_same_node(
            property.node(),
            original
        ));
        assert!(ruff_python_ast::AstNode::is_same_node(
            inherited.node(),
            original
        ));
        let overriding = &child.methods[method(child, "get")].function;
        assert!(!ruff_python_ast::AstNode::is_same_node(
            overriding.node(),
            original
        ));
    }
}
