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
    annotation: &'a ast::Expr,
) -> Option<(&'a ast::Expr, &'a str)> {
    let ast::Expr::Subscript(sub) = annotation else {
        return None;
    };
    if graph.resolve(module, &sub.value) != Some(Binding::Intrinsic(Intrinsic::Callable)) {
        return None;
    }
    let ast::Expr::Tuple(pair) = sub.slice.as_ref() else {
        return None;
    };
    let [params, ast::Expr::Name(result)] = pair.elts.as_slice() else {
        return None;
    };
    Some((params, result.id.as_str()))
}

fn named(expr: &ast::Expr, name: &str) -> bool {
    expr.as_name_expr().is_some_and(|n| n.id == name)
}

fn pack_field(p: &ast::Parameter, pack: &str, field: &str) -> bool {
    matches!(p.annotation.as_deref(), Some(ast::Expr::Attribute(a))
        if a.attr.as_str() == field && named(&a.value, pack))
}

/// Check a single-prefix decorator and find the exact callable at each
/// innermost application. A dynamic spread or a second ABI keeps the ordinary
/// diagnostic. The body checker verifies the actual provider's result.
pub(super) fn specialize(
    function: &mut Cow<'_, ast::StmtFunctionDef>,
    owner: DefinitionId,
    graph: &SourceGraph,
    classes: &ClassInfo,
    inference: &inference::Inference,
) -> Option<Signature> {
    if function.is_async
        || function.type_params.is_some()
        || !function.decorator_list.is_empty()
        || function.parameters.len() != 1
    {
        return None;
    }
    let [formal] = function.parameters.args.as_slice() else {
        return None;
    };
    if formal.default.is_some() {
        return None;
    }
    let incoming = formal.name().as_str();
    let (params, result) = callable(graph, owner.module, formal.annotation()?)?;
    let ast::Expr::Subscript(concat) = params else {
        return None;
    };
    if !named(&concat.value, "Concatenate")
        && !matches!(&*concat.value, ast::Expr::Attribute(a) if a.attr.as_str()=="Concatenate")
    {
        return None;
    }
    let ast::Expr::Tuple(items) = concat.slice.as_ref() else {
        return None;
    };
    let [first, ast::Expr::Name(tail)] = items.elts.as_slice() else {
        return None;
    };
    let (rest, output) = callable(graph, owner.module, function.returns.as_deref()?)?;
    if result != output || !named(rest, tail.id.as_str()) {
        return None;
    }
    let offset = usize::from(
        matches!(function.body.first(),Some(ast::Stmt::Expr(s)) if s.value.is_string_literal_expr()),
    );
    let [ast::Stmt::FunctionDef(inner), ast::Stmt::Return(ret)] = &function.body[offset..] else {
        return None;
    };
    let parameters = &inner.parameters;
    let args = parameters.vararg.as_deref()?;
    let kwargs = parameters.kwarg.as_deref()?;
    if inner.is_async
        || inner.type_params.is_some()
        || !inner.decorator_list.is_empty()
        || parameters.len() != 2
        || !pack_field(args, tail.id.as_str(), "args")
        || !pack_field(kwargs, tail.id.as_str(), "kwargs")
        || !named(inner.returns.as_deref()?, result)
    {
        return None;
    }
    let [ast::Stmt::Return(body)] = inner.body.as_slice() else {
        return None;
    };
    let call = body.value.as_deref()?.as_call_expr()?;
    let [ast::Expr::Call(provider), ast::Expr::Starred(star)] = call.arguments.args.as_ref() else {
        return None;
    };
    let [kw] = call.arguments.keywords.as_ref() else {
        return None;
    };
    let name = inner.name.as_str();
    if !named(&call.func, incoming)
        || !named(&star.value, args.name.as_str())
        || kw.arg.is_some()
        || !named(&kw.value, kwargs.name.as_str())
        || !provider.arguments.args.is_empty()
        || !provider.arguments.keywords.is_empty()
        || !matches!(provider.func.as_ref(), ast::Expr::Name(n) if ![name,incoming,args.name.as_str(),kwargs.name.as_str()].contains(&n.id.as_str()))
        || [name, args.name.as_str(), kwargs.name.as_str()].contains(&incoming)
    {
        return None;
    }
    let update = ret.value.as_deref()?.as_call_expr()?;
    let [wrapper, original] = update.arguments.args.as_ref() else {
        return None;
    };
    if !update.arguments.keywords.is_empty()
        || !named(wrapper, name)
        || !named(original, incoming)
        || !matches!(update.func.as_ref(),ast::Expr::Name(n) if n.id!=name && n.id!=incoming)
        || graph.resolve(owner.module, &update.func)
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
        let target =
            graph.modules[site.module].parsed.suite()[site.statement].as_function_def_stmt()?;
        if !target.decorator_list.last().is_some_and(|d| {
            graph.resolve(site.module, &d.expression) == Some(Binding::Definition(owner))
        }) {
            continue;
        }
        let input = signature(
            target,
            &[],
            graph,
            keyword_forwarding::Defaults::local(site.module),
            classes,
            None,
            &inference::Inference::default(),
        )
        .ok()?;
        if target.returns.is_none()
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
    let value = wrapper.clone();
    let range = star.range();
    let f = function.to_mut();
    let ast::Stmt::FunctionDef(inner) = &mut f.body[offset] else {
        unreachable!()
    };
    let ast::Stmt::Return(body) = &mut inner.body[0] else {
        unreachable!()
    };
    let Some(ast::Expr::Call(call)) = body.value.as_deref_mut() else {
        unreachable!()
    };
    let mut forwarded = vec![call.arguments.args[0].clone()];
    inner.parameters.vararg = None;
    inner.parameters.kwarg = None;
    for i in 0..arity {
        // A synthetic identifier cannot capture a source binding.
        let name = format!("$forward{i}");
        inner.parameters.args.push(ast::ParameterWithDefault {
            node_index: ast::AtomicNodeIndex::NONE,
            range,
            default: None,
            parameter: ast::Parameter {
                node_index: ast::AtomicNodeIndex::NONE,
                range,
                name: ast::Identifier::new(name.as_str(), range),
                annotation: None,
            },
        });
        forwarded.push(ast::Expr::Name(ast::ExprName {
            range,
            node_index: ast::AtomicNodeIndex::NONE,
            id: name.as_str().into(),
            ctx: ast::ExprContext::Load,
        }));
    }
    call.arguments.args = forwarded.into();
    call.arguments.keywords.clear();
    let ast::Stmt::Return(ret) = &mut f.body[offset + 1] else {
        unreachable!()
    };
    ret.value = Some(Box::new(value));
    Some(declared(vec![param], outgoing, inference))
}

pub(super) fn local(
    types: &Types,
    output: Type,
    inner: &ast::StmtFunctionDef,
) -> Option<Signature> {
    types.prefix_target(output)?;
    let (params, result) = types.signature(output)?;
    if params.len() != inner.parameters.args.len()
        || params.len() != inner.parameters.len()
        || inner
            .parameters
            .args
            .iter()
            .any(|p| !p.name().as_str().starts_with("$forward"))
    {
        return None;
    }
    let params = inner
        .parameters
        .args
        .iter()
        .zip(params)
        .map(|(p, ty)| calls::parameter(p.name().as_str(), ty, None))
        .collect();
    Some(declared(params, result, &inference::Inference::default()))
}
