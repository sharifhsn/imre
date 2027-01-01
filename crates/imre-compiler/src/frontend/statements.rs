//! Lowering of ordinary Python statements.

use super::*;

pub(super) type Block = (Vec<Statement>, bool);

/// A range loop has no pull instructions, so its consumer can supply the whole body.
pub(super) fn append_block(output: &mut Vec<Statement>, block: Vec<Statement>) {
    if output.capacity() == 0 {
        *output = block;
    } else {
        output.extend(block);
    }
}

pub(super) fn loop_transfer(stmt: ast::Stmt<'_>) -> Option<Statement> {
    match stmt.classify() {
        ast::StmtKind::Break(_) => Some(Statement::Break),
        ast::StmtKind::Continue(_) => Some(Statement::Continue),
        _ => None,
    }
}

/// A bare raise reuses the active exception without evaluating an operand.
pub(super) fn raised<E>(
    raise: ast::StmtRaise<'_>,
    prepare: impl FnOnce(ast::Expr<'_>) -> StdResult<Statement, E>,
) -> StdResult<Statement, E> {
    match &raise.exc() {
        Some(value) => prepare(*value),
        None => Ok(Statement::Raise(None)),
    }
}

/// A normal exit from the protected region reaches its successor only if cleanup falls through.
pub(super) fn finish_try(
    output: Option<&mut Vec<Statement>>,
    body: Vec<Statement>,
    handlers: Vec<ir::ExceptHandler>,
    orelse: Vec<Statement>,
    normal_exit: bool,
    (finalbody, final_falls): Block,
) -> bool {
    if let Some(output) = output {
        output.push(Statement::Try {
            body,
            handlers,
            orelse,
            finalbody,
        });
    }
    normal_exit && final_falls
}

pub(super) fn push_if(
    output: &mut Vec<Statement>,
    condition: Expr,
) -> (&mut Vec<Statement>, &mut Vec<Statement>) {
    let Statement::If(_, yes, no) =
        output.push_mut(Statement::If(condition, Vec::new(), Vec::new()))
    else {
        unreachable!()
    };
    (yes, no)
}

fn yield_item(item: Expr, cleanup: bool) -> Statement {
    let resume = contexts::op(ir::ProcessOperation::GeneratorYield, Type::Bool, vec![item]);
    // A suspended finally suite observes an active GeneratorExit. Build
    // the exception only on early close and only for protected sites.
    let close = if cleanup {
        Statement::raise(Expr {
            ty: Type::Exception,
            kind: ExprKind::Exception {
                kind: exception_kind("GeneratorExit").unwrap(),
                message: None,
            },
        })
    } else {
        Statement::Return(Expr::none())
    };
    Statement::If(resume, Vec::new(), vec![close])
}

impl Checker<'_> {
    fn delegate_producer(
        &mut self,
        source: ast::Expr<'_>,
        element: Type,
    ) -> Result<Vec<Statement>> {
        let site = self.source;
        let unsupported = || {
            error(
                site,
                &source,
                "yield from requires a native container or a fresh generator with the same item type",
            )
        };
        // Delegation acquires an iterator once, at the suspension site.
        // Keep the container live across yields, including mutations by
        // the caller. Never delegate to a cursor owned by another frame.
        let call = match source.classify() {
            ast::ExprKind::Call(call) if self.builtin_name(call.func()) != Some("iter") => call,
            _ => {
                let input = if let ast::ExprKind::Call(call) = source.classify() {
                    let Some([arg]) = call.arguments().args().as_array() else {
                        return Err(unsupported());
                    };
                    self.reject_builtin_keywords(call)?;
                    arg
                } else {
                    source
                };
                let value = self.expr(input)?;
                let cursor = self.builtin_container_cursor(value, &source)?;
                if self.types.cursor_element(cursor.ty) != Some(element) {
                    return Err(unsupported());
                }
                let input = self.prepare_cursor(cursor, element);
                return Ok(self.forward_producer(input));
            }
        };
        if self.class.is_some() && call.func().is_attribute_expr() {
            // This scope must be the sole owner of the nested generator.
            // A returned alias might also be resumed by another consumer.
            let cursor = self.expr(source)?;
            let mut created = &cursor;
            while let ExprKind::Scope { value, .. } = &created.kind {
                created = value;
            }
            if cursor.ty == self.types.cursor(element)
                && matches!(created.kind, ExprKind::Builtin(Builtin::GeneratorCursor, _))
            {
                let input = self.prepare_cursor(cursor, element);
                return Ok(self.forward_producer(input));
            }
            return Err(unsupported());
        }
        // The ordinary Iterator annotation alone does not establish ownership.
        // Require a registered loop producer, excluding aliases and delegation cycles.
        let binding = self.resolve(call.func());
        if let ast::ExprKind::Name(name) = call.func().classify()
            && !self.names.contains_key(name.id())
            && let Some(Binding::Definition(id)) = binding
            && id.module == self.module
            && let Some(signature) = self.functions.get(&id)
            && self.classes.producer_items.get(&signature.id)
                == Some(&native_generators::Item::Known(element))
            && let Some(ast::StmtKind::FunctionDef(child)) = self.graph.modules[id.module]
                .parsed
                .suite()
                .get(id.statement)
                .map(|node| node.classify())
            && child.name().id() == name.id()
            && child.decorator_list().is_empty()
            && (child.returns().is_some()
                || matches!(
                    child.body().last().map(|node| node.classify()),
                    Some(ast::StmtKind::For(_))
                )
                || namedtuples::tokenizer_row_owner(self.graph, self.module, child).is_some())
            && let Some(Iteration::Prepared(input)) =
                self.pipeline_input(source, Some(element), None, None)?
        {
            return Ok(self.forward_producer(input));
        }
        Err(unsupported())
    }

    fn forward_producer(&mut self, mut input: pipelines::Prepared) -> Vec<Statement> {
        // The scope owns the child on exhaustion, exception and close.
        self.forget_pull_writes(&input);
        input.next.push(pipelines::Prepared::exhaust_if_empty(
            self.local(input.ready),
        ));
        input
            .next
            .push(yield_item(self.local(input.value), self.generator_cleanup));
        input.next.push(Statement::Clear(input.value));
        input.loop_suite(Vec::new(), Vec::new())
    }

    /// Return the single completed operation. Compound lowerings write their block into `body`.
    pub(super) fn source_statement(
        &mut self,
        stmt: ast::Stmt<'_>,
        body: &mut Vec<Statement>,
    ) -> Result<(Option<Statement>, bool)> {
        Ok(match stmt.classify() {
            // An unsubscripted Final asks the checker to infer storage
            // from the assigned object, as in an imported module initializer.
            _ if !matches!(stmt.classify(), ast::StmtKind::AnnAssign(a) if a.target().is_name_expr()
                    && self.resolve(a.annotation()) != Some(Binding::Intrinsic(Intrinsic::Final)))
                && let Some((targets, rhs)) = imre_ast::assignment_parts(stmt) =>
            {
                (None, self.assignment_statement(targets, rhs, body)?)
            }
            ast::StmtKind::If(branch) => (None, self.branch(branch, body)?),
            ast::StmtKind::FunctionDef(def) => (self.define_local_function(def)?, true),
            ast::StmtKind::Expr(expr)
                if let Some(native_generators::Item::Known(element)) = self.generator_item
                    && let ast::ExprKind::YieldFrom(delegate) = expr.value().classify() =>
            {
                append_block(body, self.delegate_producer(delegate.value(), element)?);
                (None, true)
            }
            ast::StmtKind::Expr(expr) => self.effect(expr.value())?,
            ast::StmtKind::Return(ret) if !self.module_scope => (Some(self.returned(ret)?), false),
            ast::StmtKind::For(loop_) => {
                let (statements, continues) = self.iteration(loop_, true)?;
                append_block(body, statements);
                (None, continues)
            }
            ast::StmtKind::Raise(raise) => (
                Some(raised(raise, |value| self.raised_value(raise, value))?),
                false,
            ),
            ast::StmtKind::Pass(_) => (None, true),
            _ => match loop_transfer(stmt) {
                Some(transfer) if self.record_loop_transfer(&transfer) => (Some(transfer), false),
                _ => (None, self.other_statement(stmt, body)?),
            },
        })
    }
    fn branch(
        &mut self,
        branch: ast::StmtIf<'_>,
        body: &mut Vec<Statement>,
    ) -> Result<bool, String> {
        let start = body.len();
        let result = self.if_chain(branch, Some(body));
        if result.is_err() {
            body.truncate(start);
        }
        result
    }

    pub(super) fn effect(
        &mut self,
        expr: ast::Expr<'_>,
    ) -> Result<(Option<Statement>, bool), String> {
        if expr.is_string_literal_expr() || expr.is_ellipsis_literal_expr() {
            return Ok((None, true));
        }
        if self.module_scope
            && let ast::ExprKind::Name(name) = expr.classify()
            && !self.names.contains_key(name.id())
            && self.graph.closed_missing_module_probe(self.module, expr)
        {
            let failure = unbound_locals::module_name_failure(name.id());
            return Ok((Some(failure), false));
        }
        if let ast::ExprKind::Yield(yielded) = expr.classify()
            && let Some(element) = self.generator_item
            && let Some(value) = yielded.value()
        {
            let item = match element {
                native_generators::Item::Known(ty) => self.expr_expected(value, ty)?,
                native_generators::Item::Pending => {
                    // Learn the first concrete item independently of the
                    // producer's own (always None) return type. A second
                    // pass checks every yield against that layout.
                    let item = self.expr(value)?;
                    if self.inference.is_none() || item.ty == Type::Unrepresented {
                        return Err(error(
                            self.source,
                            &value,
                            "cannot infer generator item. Add an Iterator annotation",
                        ));
                    }
                    if self.types.may_own_file(item.ty, &self.classes.fields, true) {
                        return Err(error(
                            self.source,
                            &value,
                            "a yielded element cannot own a finalizable resource",
                        ));
                    }
                    self.generator_item = Some(native_generators::Item::Known(item.ty));
                    item
                }
            };
            return Ok((Some(yield_item(item, self.generator_cleanup)), true));
        }
        if let ast::ExprKind::Yield(yielded) = expr.classify()
            && let Some(handle) = self.context_handle
        {
            if let Type::YieldingContext { item, .. } = handle {
                let element = self.types.fields(Type::Tuple(item)).unwrap()[0];
                let value = match yielded.value() {
                    Some(value) => self.expr_expected(value, element)?,
                    None => self.coerce(Expr::none(), element, &expr)?,
                };
                return Ok((Some(yield_item(value, false)), true));
            }
            debug_assert!(yielded.value().is_none());
            return Ok((
                Some(Statement::Expr(contexts::op(
                    ir::ProcessOperation::ContextYield,
                    Type::None,
                    Vec::new(),
                ))),
                true,
            ));
        }
        if let ast::ExprKind::Call(call) = expr.classify() {
            match self.resolve(call.func()) {
                Some(Binding::Intrinsic(Intrinsic::AssertNever)) => {
                    return Ok((Some(self.assert_never(call, false)?), false));
                }
                Some(Binding::Intrinsic(Intrinsic::SysExit)) => {
                    return Ok((Some(Statement::Expr(self.expr(expr)?)), false));
                }
                _ => {}
            }
        }
        let enclosing = self.discarded_result.replace(expr.range());
        let result = self.expr(expr);
        self.discarded_result = enclosing;
        let mut value = result?;
        // Only a direct call selects one implementation; a dispatched override may return.
        let continues = !self.terminating_call(&value);
        if self.inference.is_some() && self.discarded_function_body() {
            return Ok((None, continues));
        }
        // A discarded run forwarding stdout to stderr needs only its exit status.
        let result = match &mut value.kind {
            ExprKind::Scope { value, .. } => value.as_mut(),
            _ => &mut value,
        };
        if let ExprKind::Builtin(
            Builtin::Process(op @ ir::ProcessOperation::Run { streams: 4, .. }, _),
            args,
        ) = &mut result.kind
            && args[0].ty == self.types.list(Type::Str)
            && let ast::ExprKind::Call(call) = expr.classify()
            && call
                .arguments()
                .keywords()
                .iter()
                .all(|kw| matches!(kw.arg().as_deref(), Some("stdout" | "check")))
        {
            *op = ir::ProcessOperation::Call {
                streams: 4,
                fixed_check: None,
            };
            result.ty = Type::Int;
            value.ty = Type::Int;
        }
        Ok((Some(Statement::Expr(value)), continues))
    }

    fn returned(&mut self, ret: ast::StmtReturn<'_>) -> Result<Statement, String> {
        let mut origin = ret.range();
        let mut value = if let Some(value) = &ret.value() {
            if let Some(repr) = self.exception_formatter {
                let value = self.expr(*value)?;
                if value.ty == Type::ObjectValue {
                    Expr {
                        ty: Type::Str,
                        kind: ExprKind::Builtin(
                            Builtin::ExceptionFormatterResult(repr),
                            vec![value],
                        ),
                    }
                } else {
                    self.coerce(value, Type::Str, &ret)?
                }
            } else if let Some(document) = self.discover_document_return {
                let writable = self.returns == Type::JsonObject
                    && self.writable_map_site(self.return_declaration);
                if documents::fresh_display(*value, document)
                    && !(self.returns == Type::JsonObject
                        && documents::plain_display(*value)
                        && (writable
                            || matches!(value.classify(), ast::ExprKind::Dict(d) if d.items().is_empty())))
                {
                    // This checked literal can take either layout during final lowering.
                    // Only an already existing mutable owner selects the document ABI.
                    self.explicit_return = true;
                    return self.expr_expected(*value, document).map(Statement::Return);
                }
                let operand = self.document_annotation_value(*value, self.returns, document)?;
                if writable {
                    self.require_writable_map(&operand);
                }
                operand
            } else if self.inferred_returns.is_some() {
                if let Some(context) = self.inferred_return_context {
                    self.expr_in_context(
                        *value,
                        context,
                        |_, _| false,
                        |checker, operand, expected, site| {
                            if operand.ty != expected
                                && checker.types.element(operand.ty).is_some()
                                && checker.types.element(expected) == Some(Type::ObjectValue)
                            {
                                // An existing mutable owner cannot change representation.
                                return Err(checker.classified_error(
                                    Kind::UnsupportedRepresentation,
                                    &site,
                                    "the inferred return retains its original mutable storage",
                                ));
                            }
                            checker.coerce(operand, expected, &site)
                        },
                        None,
                    )?
                } else {
                    self.expr(*value)?
                }
            } else {
                origin = value.range();
                if self.refine_local_result && !self.explicit_return {
                    self.returns = self.local_numeric_result(*value);
                }
                let expected = self.returns;
                self.with_declared_operand(|checker| {
                    checker.expr_in_context(
                        *value,
                        expected,
                        |_, _| false,
                        |_, value, _, _| Ok(value),
                        checker.return_declaration,
                    )
                })?
            }
        } else {
            Expr::none()
        };
        let terminates = self.terminating_call(&value);
        self.explicit_return |= !terminates;

        if let Some(types) = &mut self.inferred_returns {
            if !terminates {
                types.push((
                    value.ty,
                    ret.value().map_or(ret.range(), |node| node.range()),
                ));
            }
        } else {
            if !terminates {
                let expected = self.returns;
                value = self.record_cursor_return(value, expected, &origin)?;
                let actual = value.ty;
                let checked = self.coerce(value, expected, &origin);
                value = checked.map_err(|failure| {
                    if matches!(&failure, Failure::Diagnostic(d) if d.kind == Kind::ExactType) {
                        // Dormant numeric subtypes satisfy the source declaration,
                        // even if the fixed ABI cannot represent this return.
                        if matches!(
                            (expected, actual),
                            (Type::Int, Type::Bool) | (Type::Float, Type::Int | Type::Bool)
                        ) && self.return_declaration.is_some()
                            && self
                                .graph
                                .session
                                .unreachable_range(self.module, origin)
                                .is_some()
                        {
                            return failure.classify(Kind::UnsupportedRepresentation);
                        }
                        failure
                            .expected_from(self.return_declaration, origin)
                            .classify(Kind::ReturnType)
                    } else {
                        failure
                    }
                })?;
                if self.return_declaration.is_some() && self.native_type_proof(&value, expected) {
                    self.graph.checked_native_type(
                        self.module,
                        crate::analysis::CheckedDiagnostic::NativeReturn(origin),
                    );
                }
            }
        };
        if terminates && value.ty != self.returns {
            return Ok(Statement::Expr(value));
        }
        Ok(Statement::Return(value))
    }

    fn raised_value(
        &mut self,
        raise: ast::StmtRaise<'_>,
        value: ast::Expr<'_>,
    ) -> Result<Statement, String> {
        let raised = match self.raised_class(value)? {
            Some(exception) => exception,
            None => self.expr_expected(value, Type::Exception)?,
        };
        let (raised, cause) = match &raise.cause() {
            Some(cause) => self.exception_with_cause(raise, raised, *cause)?,
            None => (raised, None),
        };
        let origin = self.fixed_origin(raise.range(), None);
        Ok(Statement::raise_at(raised, cause, Some(origin)))
    }

    fn record_loop_transfer(&mut self, transfer: &Statement) -> bool {
        if self.loop_breaks.is_empty() {
            return false;
        }
        if self.reachable && matches!(transfer, Statement::Break) {
            let mut exits = self.take_breaks();
            self.merge_exit(&mut exits);
            *self.loop_breaks.last_mut().unwrap() = exits;
        }
        true
    }

    fn other_statement(
        &mut self,
        stmt: ast::Stmt<'_>,
        output: &mut Vec<Statement>,
    ) -> Result<bool, String> {
        // A nested try keeps this frame live while its protected and cleanup suites are checked.
        match stmt.classify() {
            ast::StmtKind::Try(try_)
                if !try_.handlers().iter().any(|handler| handler.is_star()) =>
            {
                self.try_statement(try_, output)
            }
            _ => {
                let (statements, continues) = self.specialized_statement(stmt)?;
                append_block(output, statements);
                Ok(continues)
            }
        }
    }
}

#[cfg(test)]
mod missing_module_probe_tests {
    #[test]
    fn closed_missing_name_is_catchable_but_builtin_mutation_is_not_assumed_away() {
        let positive = "import json\ntry:\n    missing_name\n    found = True\nexcept NameError:\n    found = False\nprint(found)\n";
        let graph = crate::modules::SourceGraph::single(positive).unwrap();
        assert!(crate::frontend::lower(&graph).is_ok());

        let changed = "import builtins\nbuiltins.missing_name = 42\ntry:\n    missing_name\nexcept NameError:\n    print(42)\n";
        let graph = crate::modules::SourceGraph::single(changed).unwrap();
        assert!(crate::frontend::lower(&graph).is_err());

        let captured =
            "try:\n    missing_name\nexcept NameError as error:\n    print(error.name)\n";
        let graph = crate::modules::SourceGraph::single(captured).unwrap();
        assert!(crate::frontend::lower(&graph).is_err());

        let builtin = "try:\n    range\nexcept NameError:\n    found = False\n";
        let graph = crate::modules::SourceGraph::single(builtin).unwrap();
        assert!(crate::frontend::lower(&graph).is_ok());
    }
}
