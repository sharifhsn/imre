//! Close the parameter pack of an argument-injecting source decorator.
//!
//! The provider still runs inside the lifted wrapper on every invocation.
//! The wrapper's one strong capture is also its original __wrapped__ link.
//! Neither the decorated function nor its argument packs escape this adapter
//! unless a later operation supports their exact native signatures.
use super::*;

fn declared(params: Vec<Parameter>, returns: Type, inference: &inference::Inference) -> Signature {
    let id = inference.register(
        params.iter().map(|p| Some(p.ty)).collect(),
        Some(returns),
        vec![],
    );
    Signature {
        id,
        plain_source_signature: false,
        keyword_entry: None,
        can_borrow_pack: false,
        asynchronous: false,
        parameter_declarations: vec![ParameterOrigin::Unspecified; params.len()].into(),
        params,
        returns,
        method: None,
    }
}

fn callable<'a>(
    graph: &SourceGraph,
    module: ModuleId,
    annotation: ast::Expr<'a>,
) -> Option<(ast::Expr<'a>, &'a str)> {
    let ast::ExprKind::Subscript(sub) = annotation.classify() else {
        return None;
    };
    if graph.resolve(module, sub.value()) != Some(Binding::Intrinsic(Intrinsic::Callable)) {
        return None;
    }
    let ast::ExprKind::Tuple(pair) = sub.slice().classify() else {
        return None;
    };
    let Some((params, ast::ExprKind::Name(result))) = pair
        .elts()
        .as_array()
        .map(|[node0, node1]| (node0, node1.classify()))
    else {
        return None;
    };
    Some((params, result.id()))
}

fn named(expr: ast::Expr<'_>, name: &str) -> bool {
    expr.as_name_expr().is_some_and(|n| n.id() == name)
}

fn pack_field(p: ast::Parameter<'_>, pack: &str, field: &str) -> bool {
    matches!(p.annotation().map(|node|node.classify()), Some(ast::ExprKind::Attribute(a))
        if a.attr().as_str() == field && named(a.value(), pack))
}

/// Check a single-prefix decorator and find the exact callable at each
/// innermost application. A dynamic spread or a second ABI keeps the ordinary
/// diagnostic. The body checker verifies the actual provider's result.
pub(super) fn specialize(
    function: &mut Declaration<'_>,
    owner: DefinitionId,
    graph: &SourceGraph,
    classes: &ClassInfo,
    inference: &inference::Inference,
) -> Option<Signature> {
    if function.node().is_async()
        || function.node().type_params().is_some()
        || !function.node().decorator_list().is_empty()
        || function.node().parameters().len() != 1
    {
        return None;
    }
    let [formal] = imre_ast::positional_or_keyword(function.node().parameters()).as_array()?;
    if formal.default().is_some() {
        return None;
    }
    let incoming = formal.name().as_str();
    let (params, result) = callable(graph, owner.module, formal.annotation()?)?;
    let ast::ExprKind::Subscript(concat) = params.classify() else {
        return None;
    };
    if !named(concat.value(), "Concatenate")
        && !matches!(concat.value().classify(), ast::ExprKind::Attribute(a) if a.attr().as_str()=="Concatenate")
    {
        return None;
    }
    let ast::ExprKind::Tuple(items) = concat.slice().classify() else {
        return None;
    };
    let Some((first, ast::ExprKind::Name(tail))) = items
        .elts()
        .as_array()
        .map(|[node0, node1]| (node0, node1.classify()))
    else {
        return None;
    };
    let (rest, output) = callable(graph, owner.module, function.node().returns()?)?;
    if result != output || !named(rest, tail.id()) {
        return None;
    }
    let offset = usize::from(
        matches!(function.node().body().first().map(|node|node.classify()),Some(ast::StmtKind::Expr(s)) if s.value().is_string_literal_expr()),
    );
    let Some(
        [
            ast::StmtKind::FunctionDef(inner),
            ast::StmtKind::Return(ret),
        ],
    ) = &function
        .node()
        .body()
        .slice(offset..)
        .as_array()
        .map(|nodes| nodes.map(|node| node.classify()))
    else {
        return None;
    };
    let parameters = &inner.parameters();
    let args = parameters.first_vararg()?;
    let kwargs = parameters.last_kwarg()?;
    if inner.is_async()
        || inner.type_params().is_some()
        || !inner.decorator_list().is_empty()
        || parameters.len() != 2
        || !pack_field(args, tail.id(), "args")
        || !pack_field(kwargs, tail.id(), "kwargs")
        || !named(inner.returns()?, result)
    {
        return None;
    }
    let Some([ast::StmtKind::Return(body)]) = inner
        .body()
        .as_array()
        .map(|nodes| nodes.map(|node| node.classify()))
    else {
        return None;
    };
    let call = body.value()?.as_call_expr()?;
    let Some([ast::ExprKind::Call(provider), ast::ExprKind::Starred(star)]) = call
        .arguments()
        .args()
        .as_array()
        .map(|nodes| nodes.map(|node| node.classify()))
    else {
        return None;
    };
    let [kw] = call.arguments().keywords().as_array()?;
    let name = inner.name().as_str();
    if !named(call.func(), incoming)
        || !named(star.value(), args.name().as_str())
        || kw.arg().is_some()
        || !named(kw.value(), kwargs.name().as_str())
        || !provider.arguments().args().is_empty()
        || !provider.arguments().keywords().is_empty()
        || !matches!(provider.func().classify(), ast::ExprKind::Name(n) if ![name,incoming,args.name().as_str(),kwargs.name().as_str()].contains(&n.id()))
        || [name, args.name().as_str(), kwargs.name().as_str()].contains(&incoming)
    {
        return None;
    }
    let update = ret.value()?.as_call_expr()?;
    let [wrapper, original] = update.arguments().args().as_array()?;
    if !update.arguments().keywords().is_empty()
        || !named(wrapper, name)
        || !named(original, incoming)
        || !matches!(update.func().classify(),ast::ExprKind::Name(n) if n.id()!=name && n.id()!=incoming)
        || graph.resolve(owner.module, update.func())
            != Some(Binding::Intrinsic(Intrinsic::UpdateWrapper))
    {
        return None;
    }

    let prefix = annotation(
        first,
        graph,
        owner.module,
        classes.declarations,
        classes.types,
    )
    .ok()?;
    let mut selected = None;
    for site in &graph.decorated_functions {
        let target = graph.modules[site.module]
            .parsed
            .suite()
            .at(site.statement)
            .as_function_def_stmt()?;
        if !target.decorator_list().last().is_some_and(|d| {
            graph.resolve(site.module, d.expression()) == Some(Binding::Definition(owner))
        }) {
            continue;
        }
        let input = signature(
            target,
            Default::default(),
            graph,
            keyword_forwarding::Defaults::local(site.module),
            classes,
            None,
            &inference::Inference::default(),
        )
        .ok()?;
        if target.returns().is_none()
            || input.asynchronous
            || !input.params.iter().all(|p| {
                p.kind.accepts_positional() && p.default.is_none() && p.ty != Type::Unrepresented
            })
            || input.returns == Type::Unrepresented
            || input.params.first()?.ty != prefix
        {
            return None;
        }
        let layout = (
            input.params.iter().map(|p| p.ty).collect::<Vec<_>>(),
            input.returns,
        );
        if selected.as_ref().is_some_and(|old| *old != layout) {
            return None;
        }
        selected = Some(layout);
    }
    let (inputs, returns) = selected?;
    let arity = inputs.len() - 1;
    let public = classes.types.callable(inputs[1..].to_vec(), returns);
    let target = classes.types.callable(inputs, returns);
    let outgoing = classes.types.prefix_wrapper(public, target);
    let param = calls::parameter(incoming, target, None);
    let range = star.range();
    let mut edit = FunctionEdit::new(function.node());
    let b = &mut edit.builder;
    let mut forwarded = vec![b.copy_node(call.arguments().args().at(0))];
    let mut items = Vec::with_capacity(arity);
    for i in 0..arity {
        // A synthetic identifier cannot capture a source binding.
        let label = format!("$forward{i}");
        let name = syntax::ident(b, range, &label);
        items.push(b.add(ast::build::Parameter {
            range,
            name,
            kind: ast::ParameterKind::PositionalOrKeyword,
            annotation: None,
            default: None,
        }));
        forwarded.push(syntax::load(b, range, &label));
    }
    let func = b.copy_node(call.func());
    let value = Some(
        syntax::call(
            b,
            call.range(),
            func,
            call.arguments().range(),
            forwarded,
            [],
        )
        .into(),
    );
    let returned: syntax::StmtId = b
        .add(ast::build::StmtReturn {
            range: body.range(),
            value,
        })
        .into();
    let body = b.list([returned]);
    let items = b.list(items);
    let parameters = b.add(ast::build::Parameters {
        range: inner.parameters().range(),
        items,
    });
    let name = b.copy_node(inner.name());
    let returns = inner.returns().map(|v| b.copy_node(v));
    let forwarded = b.add(ast::build::StmtFunctionDef {
        range: inner.range(),
        is_async: false,
        name,
        parameters,
        body,
        returns,
        type_params: None,
        decorator_list: Default::default(),
    });
    let value = Some(b.copy_node(wrapper));
    let mut statements: Vec<_> = edit
        .source
        .body()
        .slice(..offset)
        .iter()
        .map(|s| b.copy_node(s))
        .collect();
    statements.push(forwarded.into());
    statements.push(
        b.add(ast::build::StmtReturn {
            range: ret.range(),
            value,
        })
        .into(),
    );
    edit.body = Some(b.list(statements));
    *function = edit.finish();
    Some(declared(vec![param], outgoing, inference))
}

pub(super) fn local(
    types: &Types,
    output: Type,
    inner: ast::StmtFunctionDef<'_>,
) -> Option<Signature> {
    types.prefix_target(output)?;
    let (params, result) = types.signature(output)?;
    if params.len() != inner.parameters().iter_positional_or_keyword().count()
        || params.len() != inner.parameters().len()
        || inner
            .parameters()
            .iter_positional_or_keyword()
            .any(|p| !p.name().as_str().starts_with("$forward"))
    {
        return None;
    }
    let params = inner
        .parameters()
        .iter_positional_or_keyword()
        .zip(params)
        .map(|(p, ty)| calls::parameter(p.name().as_str(), ty, None))
        .collect();
    Some(declared(params, result, &inference::Inference::default()))
}
