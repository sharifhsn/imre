//! Demand-driven native instances of module-level `list[T] -> T` functions.
//! Inference can use the element type immediately. Only the final lowering
//! drains the worklist, after module globals and ordinary signatures settle.

use indexmap::IndexMap;

use super::*;

pub(super) fn is_list_template(
    graph: &SourceGraph,
    owner: DefinitionId,
    function: &ast::StmtFunctionDef,
) -> bool {
    let Some(parameters) = &function.type_params else {
        return false;
    };
    let [ast::TypeParam::TypeVar(var)] = parameters.type_params.as_slice() else {
        return false;
    };
    let params = &function.parameters;
    if var.bound.is_some()
        || var.default.is_some()
        || var.name.as_str() == "list"
        || function.is_async
        || !function.decorator_list.is_empty()
        || params.vararg.is_some()
        || params.kwarg.is_some()
        || params.len() != 1
        || imre_ast::code_flags::is_generator(&function.body)
    {
        return false;
    }
    let Some(param) = params.iter_non_variadic_params().next() else {
        return false;
    };
    let Some(ast::Expr::Subscript(list)) = param.annotation() else {
        return false;
    };
    let is_var = |e: &ast::Expr| e.as_name_expr().is_some_and(|n| n.id == var.name.id);
    param.default.is_none()
        && list.value.as_name_expr().is_some_and(|n| n.id == "list")
        && graph.resolve(owner.module, &list.value).is_none()
        && is_var(&list.slice)
        && function.returns.as_deref().is_some_and(is_var)
        // A runtime read of T would need the actual Python type parameter.
        && !ast::helpers::any_over_body(&function.body, is_var)
}

#[derive(Default)]
pub(super) struct Instances {
    // Insertion order is also the worklist. Never hold a borrow across lowering.
    ids: IndexMap<(DefinitionId, Type), usize>,
    current: Option<DefinitionId>,
    edges: HashMap<DefinitionId, HashSet<DefinitionId>>,
}

impl Instances {
    // Check the declaration graph, not the concrete instances: f(xs) calling
    // f([xs]) otherwise creates an unbounded sequence of different layouts.
    fn record_call(&mut self, callee: DefinitionId) -> bool {
        let Some(caller) = self.current else {
            return true;
        };
        if !self.edges.entry(caller).or_default().insert(callee) {
            return true;
        }
        let mut pending = vec![callee];
        let mut seen = HashSet::new();
        while let Some(node) = pending.pop() {
            if node == caller {
                return false;
            }
            if seen.insert(node)
                && let Some(next) = self.edges.get(&node)
            {
                pending.extend(next.iter().copied());
            }
        }
        true
    }
}

impl Checker<'_> {
    pub(super) fn generic_call(
        &mut self,
        call: &ast::ExprCall,
        owner: DefinitionId,
        template: &ast::StmtFunctionDef,
    ) -> Result<Expr> {
        let arguments = fixed_display_call_arguments(call, &template.parameters, false);
        let Some([(_, argument)]) = arguments.as_deref() else {
            return Err(error(
                self.source,
                call,
                "expected one list argument matching the generic parameter",
            ));
        };
        let value = self.expr(argument)?;
        let Some(element) = self.types.element(value.ty) else {
            return Err(error(
                self.source,
                *argument,
                "a generic list argument needs a concrete list element type",
            ));
        };
        let mut instances = self.helpers.generics.borrow_mut();
        if !instances.record_call(owner) {
            return Err(error(
                self.source,
                call,
                "recursive generic functions are unsupported",
            ));
        }
        let id = *instances
            .ids
            .entry((owner, element))
            .or_insert_with(|| self.helpers.reserve());
        drop(instances);
        // A helper ID belongs to this lowering, even if another caller reserved it.
        self.default_reads = None;
        self.class_reads.borrow_mut().insert(owner);
        self.calls.insert(id);
        let site = ir::CallSite::Fixed(self.call_origin(call));
        Ok(Expr {
            ty: element,
            kind: ExprKind::Call(id, ir::CallArgs::positional_at(vec![value], site)),
        })
    }
}

pub(super) fn lower_instances<'a>(
    graph: &SourceGraph,
    classes: &ClassInfo<'_>,
    helpers: &Helpers,
    checker_for: impl Fn(ModuleId) -> Checker<'a>,
) -> StdResult<(), Diagnostic> {
    let mut index = 0;
    loop {
        let ((owner, element), id) = {
            let mut instances = helpers.generics.borrow_mut();
            let Some((&key, &id)) = instances.ids.get_index(index) else {
                break;
            };
            instances.current = Some(key.0);
            (key, id)
        };
        index += 1;
        let checker = checker_for(owner.module);
        let template = classes.generic_functions[&owner];
        let params = &template.parameters;
        let name = params.iter_non_variadic_params().next().unwrap().name();
        let signature = Signature {
            id,
            plain_source_signature: false,
            asynchronous: false,
            parameter_declarations: Arc::default(),
            params: vec![ParameterKind::fixed(params, 0).parameter(
                name.as_str(),
                checker.types.list(element),
                None,
            )],
            returns: element,
            method: None,
        };
        let (body, _) = lower_body(checker, template, &signature)
            .map_err(|failure| failure.terminal_in(graph, owner.module))?;
        let mut class_reads = body.facts.class_reads;
        graph.ordered_reads(owner.module, &template.body, true, &mut class_reads);
        helpers.finish(
            id,
            comprehensions::Helper {
                module: owner.module,
                function: body.function,
                calls: body.facts.calls,
                class_reads,
                source_frame: true,
            },
        );
    }
    // The default check covers unused declarations too. Without a call there
    // is no concrete layout with which to check the template body.
    let instances = helpers.generics.borrow();
    let checked: HashSet<_> = instances.ids.keys().map(|&(owner, _)| owner).collect();
    if let Some((owner, function)) = classes
        .generic_functions
        .iter()
        .filter(|(owner, _)| !checked.contains(*owner))
        .min_by_key(|(owner, _)| (owner.module, owner.statement))
    {
        return Err(graph.modules[owner.module].diagnostic(
            &function.name,
            "generic function needs a direct call with a concrete list. Use --reachable-only to omit unused functions",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn direct_calls_share_one_target_per_definition_and_element_type() {
        let graph = SourceGraph::single(
            "def first[T](xs: list[T]) -> T: return xs[0]\n\
             def last[T](xs: list[T]) -> T: return xs[-1]\n\
             print(first([7]), first([(10, 20)])[1], first(xs=[41]), last([1, 2]))\n",
        )
        .unwrap();
        let module = lower(&graph).unwrap();
        let mut targets = Vec::new();
        ir::walk_expressions(&module.entry.body, &mut |expr| {
            if let ExprKind::Call(id, args) = &expr.kind {
                let function = &module.functions[*id];
                assert_eq!(
                    module.types.element(args.values[0].ty),
                    Some(function.returns)
                );
                assert_eq!(expr.ty, function.returns);
                targets.push(*id);
            }
        });
        assert_eq!(targets.len(), 4);
        assert_eq!(targets[0], targets[2]);
        assert_eq!(targets.iter().collect::<HashSet<_>>().len(), 3);
        assert_eq!(module.functions.len(), 3);
    }
}
