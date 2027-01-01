//! Cold native calls capture source-ordered arguments. Only await, task-group
//! scheduling, or an event-loop runner can enter an asynchronous function body.

use super::*;
use crate::ir::ProcessOperation as Op;

fn operation(op: Op, ty: Type, args: Vec<Expr>) -> Expr {
    Expr {
        ty,
        kind: ExprKind::Builtin(Builtin::process(op), args),
    }
}

impl Checker<'_> {
    pub(super) fn indirect_coroutine(
        &self,
        callable: Expr,
        mut values: Vec<Expr>,
        returns: Type,
    ) -> Expr {
        let signature = callable.ty;
        values.reserve_exact(1);
        values.insert(0, callable);
        self.framed_call(
            Op::IndirectCoroutine {
                signature,
                result: self.types.awaited(returns).unwrap(),
            },
            returns,
            values,
        )
    }

    pub(super) fn framed_call(&self, op: Op, returns: Type, fields: Vec<Expr>) -> Expr {
        let ty = self
            .types
            .tuple(fields.iter().map(|field| field.ty).collect());
        let frame = Expr {
            ty,
            kind: ExprKind::Tuple(fields),
        };
        operation(op, returns, vec![frame])
    }

    pub(super) fn async_gather(&mut self, call: ast::ExprCall<'_>) -> Result<Expr, String> {
        let tasks = match call.arguments().args() {
            items0
                if let Some([ast::ExprKind::Starred(args)]) = items0
                    .as_array()
                    .map(|nodes| nodes.map(|node| node.classify())) =>
            {
                self.expr(args.value())?
            }
            args => {
                let values = args
                    .iter()
                    .map(|arg| self.expr(arg))
                    .collect::<std::result::Result<Vec<_>, _>>()?;
                let first = values.first().ok_or_else(|| {
                    error(
                        self.source,
                        &call,
                        "empty gather needs a typed list of coroutines",
                    )
                })?;
                if values.iter().any(|value| value.ty != first.ty) {
                    return Err(error(
                        self.source,
                        &call,
                        "gather arguments need a common result type",
                    ));
                }
                Expr {
                    ty: self.types.list(first.ty),
                    kind: ExprKind::List(values),
                }
            }
        };
        let result = self
            .types
            .element(tasks.ty)
            .and_then(|item| self.types.awaited(item))
            .ok_or_else(|| {
                error(
                    self.source,
                    &call,
                    "gather requires coroutines or tasks sharing one result type",
                )
            })?;
        let report = match call.arguments().keywords() {
            items0 if let Some([]) = items0.as_array() => Expr::boolean(false),
            items0
                if let Some([keyword]) = items0.as_array()
                    && keyword.arg().as_deref() == Some("return_exceptions") =>
            {
                self.expr_expected(keyword.value(), Type::Bool)?
            }
            _ => {
                return Err(error(
                    self.source,
                    &call,
                    "gather accepts only return_exceptions",
                ));
            }
        };
        let element = if matches!(report.kind, ExprKind::Bool(false)) {
            result
        } else {
            self.types
                .union(&[result, Type::Exception])
                .ok_or_else(|| {
                    error(
                        self.source,
                        &call,
                        "gather with return_exceptions needs a fixed record result",
                    )
                })?
        };
        let payload = self.types.payload(result).unwrap_or(result);
        let tagged = element != result && matches!(payload, Type::Class(_));
        Ok(operation(
            Op::Gather { element, tagged },
            self.types.list(element),
            vec![tasks, report],
        ))
    }

    pub(super) fn call_value(
        &mut self,
        signature: &Signature,
        result: Type,
        mut args: ir::CallArgs,
    ) -> Expr {
        let context = self
            .classes
            .contexts
            .get(&signature.id)
            .copied()
            .or_else(|| {
                self.classes
                    .producer_items
                    .contains_key(&signature.id)
                    .then_some(Type::GeneratorContext)
            });
        if !signature.asynchronous && context.is_none() {
            if let ir::CallSite::Written(range, end) = args.site {
                args.site = ir::CallSite::Fixed(self.fixed_origin(range, Some((end, b'('))));
            }
            return Expr {
                ty: result,
                kind: ExprKind::Call(signature.id, args),
            };
        }
        let (ty, op) = if let Some(handle) = context {
            (
                handle,
                Op::ContextNew {
                    function: signature.id,
                },
            )
        } else {
            (
                self.types.coroutine(result),
                Op::Coroutine {
                    function: signature.id,
                    result,
                },
            )
        };
        // Initialized native locals already own their arguments. Otherwise capture
        // every written operand before forming the private frame in parameter order.
        let mut scope = calls::ArgumentScope::default();
        if !args.values.iter().all(
            |value| matches!(value.kind, ExprKind::Local(slot) if self.assigned.contains(&slot)),
        ) {
            let values = args.values.into_iter();
            args.values = values.map(|arg| scope.hold(self, arg)).collect();
        }
        let frame = scope.finish(self.framed_call(op, ty, args.into_formal_order()));
        // Bound methods and super() share this builder. Create the cursor
        // after evaluating the receiver and arguments, before any pull.
        if signature.method.is_some()
            && let Some(&native_generators::Item::Known(item)) =
                self.classes.producer_items.get(&signature.id)
        {
            return Expr {
                ty: self.types.cursor(item),
                kind: ExprKind::Builtin(Builtin::GeneratorCursor, vec![frame]),
            };
        }
        frame
    }

    pub(super) fn task_await(
        &self,
        value: Expr,
        run: bool,
        site: &impl Ranged,
    ) -> Result<Expr, String> {
        let operand = value.ty;
        let result = {
            self.types.awaited(operand).ok_or_else(|| {
                error(
                    self.source,
                    site,
                    "await requires a typed coroutine or task",
                )
            })?
        };
        Ok(operation(
            if run { Op::RunLoop } else { Op::Await },
            result,
            vec![value],
        ))
    }

    pub(super) fn async_builtin(
        &mut self,
        kind: Intrinsic,
        call: ast::ExprCall<'_>,
    ) -> Result<Expr, String> {
        self.reject_builtin_keywords(call)?;
        match (kind, call.arguments().args()) {
            (Intrinsic::NewLoop, items0) if let Some([]) = items0.as_array() => {
                Ok(operation(Op::NewLoop, Type::EventLoop, vec![]))
            }
            (Intrinsic::SetLoop, items0) if let Some([event_loop]) = items0.as_array() => {
                Ok(operation(
                    Op::SetLoop,
                    Type::None,
                    vec![self.expr_expected(event_loop, Type::EventLoop)?],
                ))
            }
            (Intrinsic::EnsureTask, items0) if let Some([coroutine]) = items0.as_array() => {
                let coroutine = self.expr(coroutine)?;
                let (Type::Coroutine(id) | Type::Task(id)) = coroutine.ty else {
                    return Err(error(
                        self.source,
                        &call,
                        "ensure_future requires a coroutine or task",
                    ));
                };
                Ok(operation(Op::EnsureTask, Type::Task(id), vec![coroutine]))
            }
            (Intrinsic::RunLoop, items0) if let Some([value]) = items0.as_array() => {
                let value = self.expr(value)?;
                self.task_await(value, true, &call)
            }
            (Intrinsic::TaskGroup, items0) if let Some([]) = items0.as_array() => {
                Ok(operation(Op::TaskGroup, Type::TaskGroup, vec![]))
            }
            (Intrinsic::Semaphore, items0) if let Some([count]) = items0.as_array() => {
                Ok(operation(
                    Op::Semaphore,
                    Type::Semaphore,
                    vec![self.expr_expected(count, Type::Int)?],
                ))
            }
            _ => Err(error(self.source, &call, "unsupported asyncio arguments")),
        }
    }

    pub(super) fn task_method(
        &mut self,
        value: Expr,
        attr: ast::ExprAttribute<'_>,
        call: ast::ExprCall<'_>,
    ) -> Result<Expr, String> {
        self.reject_builtin_keywords(call)?;
        match (value.ty, attr.attr().as_str(), call.arguments().args()) {
            (Type::EventLoop, "run_until_complete", items0)
                if let Some([future]) = items0.as_array() =>
            {
                let future = self.expr(future)?;
                let result = self.types.awaited(future.ty).ok_or_else(|| {
                    error(
                        self.source,
                        &call,
                        "loop.run_until_complete requires an awaitable",
                    )
                })?;
                Ok(operation(Op::RunUntilComplete, result, vec![value, future]))
            }
            (Type::EventLoop, "close", items0) if let Some([]) = items0.as_array() => {
                Ok(operation(Op::CloseLoop, Type::None, vec![value]))
            }
            (Type::EventLoop, "add_signal_handler", items0)
                if let Some((number, ast::ExprKind::Attribute(cancel))) = items0
                    .as_array()
                    .map(|[node0, node1]| (node0, node1.classify()))
                    && cancel.attr().as_str() == "cancel" =>
            {
                let number = self.expr_expected(number, Type::Int)?;
                let task = self.expr(cancel.value())?;
                if !matches!(task.ty, Type::Task(_)) {
                    return Err(error(
                        self.source,
                        &call,
                        "signal handler requires a bound task.cancel",
                    ));
                }
                Ok(operation(
                    Op::LoopSignal,
                    Type::None,
                    vec![value, number, task],
                ))
            }
            (Type::Task(_), "cancel", items0) if let Some([]) = items0.as_array() => {
                Ok(operation(Op::CancelTask, Type::Bool, vec![value]))
            }
            (Type::TaskGroup, "create_task", items0)
                if let Some([coroutine]) = items0.as_array() =>
            {
                let coroutine = self.expr(coroutine)?;
                let Type::Coroutine(id) = coroutine.ty else {
                    return Err(error(
                        self.source,
                        &call,
                        "TaskGroup.create_task requires a coroutine",
                    ));
                };
                Ok(operation(
                    Op::CreateTask,
                    Type::Task(id),
                    vec![value, coroutine],
                ))
            }
            (Type::Task(_), "result", items0) if let Some([]) = items0.as_array() => Ok(operation(
                Op::TaskResult,
                self.types.awaited(value.ty).unwrap(),
                vec![value],
            )),
            _ => Err(error(self.source, &call, "unsupported asyncio task method")),
        }
    }

    pub(super) fn async_with(
        &mut self,
        items: ast::NodeList<'_, ast::kind::WithItem>,
        suite: ast::Suite<'_>,
    ) -> Result<(Vec<Statement>, bool), String> {
        let Some((item, remaining)) = items.split_first() else {
            return self.block(suite);
        };

        let value = self.expr(item.context_expr())?;
        let ty = value.ty;
        if !matches!(ty, Type::TaskGroup | Type::Semaphore) {
            return Err(error(
                self.source,
                &item,
                "async with requires a TaskGroup or Semaphore",
            ));
        }
        let slot = self.hidden(ty);
        let mut body = vec![Statement::Assign(slot, value)];
        body.push(Statement::Expr(operation(
            if ty == Type::Semaphore {
                Op::Acquire
            } else {
                Op::EnterGroup
            },
            Type::None,
            vec![self.local(slot)],
        )));
        let mut entered = Vec::new();
        if let Some(target) = &item.optional_vars() {
            let value = if ty == Type::Semaphore {
                Expr::none()
            } else {
                self.local(slot)
            };
            self.assign(*target, value, Some(&mut entered))?;
        }
        let (rest, falls) = self.async_with(remaining, suite)?;
        entered.extend(rest);
        let handlers = if ty == Type::TaskGroup {
            let error = self.hidden(Type::Exception);
            vec![ir::ExceptHandler {
                matcher: crate::ir::ExceptionMatcher::Categories(vec![0]),
                name: Some(error),
                body: vec![
                    Statement::Expr(operation(
                        Op::AbortGroup,
                        Type::None,
                        vec![self.local(slot), self.local(error)],
                    )),
                    Statement::Raise(None),
                ],
            }]
        } else {
            vec![]
        };
        body.push(Statement::Try {
            body: entered,
            handlers,
            orelse: vec![],
            finalbody: vec![Statement::Expr(operation(
                if ty == Type::Semaphore {
                    Op::Release
                } else {
                    Op::JoinGroup
                },
                Type::None,
                vec![self.local(slot)],
            ))],
        });
        Ok((
            vec![Statement::Scope {
                body,
                clear: vec![slot],
            }],
            falls,
        ))
    }
}
