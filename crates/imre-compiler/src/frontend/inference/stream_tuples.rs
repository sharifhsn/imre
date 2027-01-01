//! Preserve concrete stream records returned alongside ordinary tuple fields.
//! A type assertion supplies no representation proof. Direct declarations
//! give candidate layouts and the normal checker still checks every store.

use super::*;

fn asserted_value<'a>(
    graph: &SourceGraph,
    module: ModuleId,
    value: ast::Expr<'a>,
) -> ast::Expr<'a> {
    if let Some(call) = value.as_call_expr()
        && call.arguments().keywords().is_empty()
        && let Some([_, operand]) = call.arguments().args().as_array()
        && graph.resolve(module, call.func()) == Some(Binding::Intrinsic(Intrinsic::Cast))
    {
        return operand;
    }
    value
}

/// Look through a single local assigned directly from a factory. If the
/// local changes later, its actual checked type still has to fit the field.
fn producer<'a>(
    graph: &SourceGraph,
    module: ModuleId,
    function: ast::StmtFunctionDef<'a>,
    value: ast::Expr<'a>,
) -> Option<ast::ExprCall<'a>> {
    let value = asserted_value(graph, module, value);
    if let Some(name) = value.as_name_expr() {
        struct Assignments<'a> {
            name: ast::ExprName<'a>,
            sources: Vec<ast::Expr<'a>>,
        }
        impl<'a> Visitor<'a> for Assignments<'a> {
            fn visit_stmt(&mut self, stmt: ast::Stmt<'a>) {
                if stmt.start() >= self.name.start()
                    || matches!(
                        stmt.classify(),
                        ast::StmtKind::ClassDef(_) | ast::StmtKind::FunctionDef(_)
                    )
                {
                    return;
                }
                if let ast::StmtKind::Assign(assign) = stmt.classify()
                    && let Some([ast::ExprKind::Name(target)]) = assign
                        .targets()
                        .as_array()
                        .map(|nodes| nodes.map(|node| node.classify()))
                    && target.id() == self.name.id()
                    && assign.end() <= self.name.start()
                {
                    self.sources.push(assign.value());
                }
                ast::visitor::walk_stmt(self, stmt.classify());
            }
            fn visit_expr(&mut self, _: ast::Expr<'a>) {}
        }
        let mut assignments = Assignments {
            name,
            sources: Vec::new(),
        };
        assignments.visit_body(function.body());
        let [source] = assignments.sources.as_slice() else {
            return None;
        };
        return asserted_value(graph, module, *source).as_call_expr();
    }
    value.as_call_expr()
}

impl Inference {
    pub(super) fn stream_tuple_results(
        &self,
        graph: &SourceGraph,
        owners: &[DefinitionId],
        definitions: &mut [FunctionDefinition<'_>],
        signatures: &mut HashMap<DefinitionId, Signature>,
        classes: &ClassInfo,
        types: &Types,
    ) {
        use crate::classes::AttributeDelegate;
        for (module, function, sig) in definitions {
            let function = function.node();
            if sig.method.is_some()
                || sig.asynchronous
                || !function.decorator_list().is_empty()
                || !types.is_plain_tuple(sig.returns)
                || self.generics.borrow().contains_key(&sig.id)
            {
                continue;
            }
            let Some(mut fields) = types.fields(sig.returns) else {
                continue;
            };
            if !fields.iter().any(|&ty| types.is_io_union(ty)) {
                continue;
            }
            let mut candidates = vec![Vec::new(); fields.len()];
            let operands = graph.session.operand_types(*module);
            for ret in crate::analysis::explicit_returns(function) {
                let Some(ast::ExprKind::Tuple(tuple)) = ret.value().map(|node| node.classify())
                else {
                    continue;
                };
                if tuple.elts().len() != fields.len()
                    || tuple.elts().iter().any(ast::Expr::is_starred_expr)
                {
                    continue;
                }
                for (i, value) in tuple.elts().iter().enumerate() {
                    if !types.is_io_union(fields[i]) {
                        continue;
                    }
                    let Some(call) = producer(graph, *module, function, value) else {
                        continue;
                    };
                    let Some(Binding::Definition(target)) = graph.resolve(*module, call.func())
                    else {
                        continue;
                    };
                    if let Some(&id) = classes.declarations.ids.get(&target)
                        && operands.class_literal_declaration(call.func()) == Some(target)
                    {
                        let class = &classes.declarations.definitions[id];
                        if class.text_wrapper()
                            || matches!(class.attribute_delegate, Some(AttributeDelegate::Field(_)))
                        {
                            candidates[i].push(id);
                        }
                    } else if let Some(factory) = signatures.get(&target)
                        && operands.function_declaration(call.func()) == Some(target)
                    {
                        match factory.returns {
                            Type::Class(id)
                                if classes.declarations.definitions[id].text_wrapper() =>
                            {
                                candidates[i].push(id)
                            }
                            ty => {
                                candidates[i].extend(types.stream_records(ty).unwrap_or_default())
                            }
                        }
                    }
                }
            }
            let mut changed = false;
            for (field, records) in fields.iter_mut().zip(candidates) {
                if !records.is_empty()
                    && let Some(wide) = types.record_stream(records)
                {
                    *field = wide;
                    changed = true;
                }
            }
            if changed {
                sig.returns = types.tuple(fields);
                self.pending.borrow_mut()[sig.id].returns = Some(sig.returns);
                sig.plain_source_signature = false;
                signatures.insert(owners[sig.id], sig.clone());
            }
        }
    }
}
