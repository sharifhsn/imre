//! Enter and resume single-yield generator context managers through the same
//! finally lowering as sealed file and temporary-directory scopes.

use super::*;
use crate::ir::ProcessOperation as Op;

/// Distinct file handles can reuse a name if every access is dominated by
/// its own enter. Never split a binding observed between or after suites,
/// rebound inside a suite, or captured for a deferred read.
pub(super) fn independent_file_targets(stmts: ast::Suite<'_>, name: &str) -> bool {
    use ruff_python_ast::visitor::{Visitor, walk_expr, walk_stmt};

    struct Uses<'a> {
        name: &'a str,
        inside: bool,
        valid: bool,
    }
    impl<'a> Visitor<'a> for Uses<'_> {
        fn visit_expr(&mut self, expr: ast::Expr<'a>) {
            match expr.classify() {
                ast::ExprKind::Name(n) if n.id() == self.name => {
                    self.valid &= self.inside && n.ctx() == ast::ExprContext::Load;
                }
                ast::ExprKind::Generator(_) | ast::ExprKind::Lambda(_) if self.inside => {
                    self.valid = false;
                }
                _ => walk_expr(self, expr.classify()),
            }
        }

        fn visit_stmt(&mut self, stmt: ast::Stmt<'a>) {
            if !self.valid {
                return;
            }
            if self.inside
                && matches!(
                    stmt.classify(),
                    ast::StmtKind::FunctionDef(_) | ast::StmtKind::ClassDef(_)
                )
            {
                self.valid = false;
            } else if let ast::StmtKind::With(block) = stmt.classify()
                && let Some([item]) = block.items().as_array()
                && let Some(ast::ExprKind::Name(n)) =
                    item.optional_vars().map(|node| node.classify())
                && n.id() == self.name
            {
                self.valid &= !self.inside;
                self.visit_expr(item.context_expr());
                self.inside = true;
                self.visit_body(block.body());
                self.inside = false;
            } else {
                walk_stmt(self, stmt.classify());
            }
        }
    }
    let mut uses = Uses {
        name,
        inside: false,
        valid: true,
    };
    uses.visit_body(stmts);
    uses.valid
}

pub(super) fn decorated(
    method: ast::StmtFunctionDef<'_>,
    graph: &SourceGraph,
    module: usize,
) -> bool {
    matches!(method.decorator_list().as_array(), Some([decorator])
        if graph.resolve(module, decorator.expression()) == Some(Binding::Intrinsic(Intrinsic::ContextManager)))
}

/// The source call constructs a suspended manager. Only entering it
/// executes the body. Its checked frame returns None independently of the
/// type of the value transferred at the single suspension point.
pub(super) fn prepare(
    function: &mut Declaration<'_>,
    graph: &SourceGraph,
    module: ModuleId,
    classes: &Classes,
    types: &Types,
    owner: Option<usize>,
) -> StdResult<Option<Type>, Report> {
    if !decorated(function.node(), graph, module) {
        return Ok(None);
    }
    let element = match function.node().returns() {
        None => Type::None,
        Some(n) if n.is_none_literal_expr() => Type::None,
        Some(annotation) => {
            let payload = annotation
                .as_subscript_expr()
                .and_then(|sub| match graph.resolve_type(module, sub.value()) {
                    Some(Binding::Intrinsic(Intrinsic::Iterator)) => Some(sub.slice()),
                    Some(Binding::Intrinsic(Intrinsic::Named("typing.Generator"))) => {
                        if let Some(tuple) = sub.slice().as_tuple_expr() {
                            ((2..=3).contains(&tuple.elts().len())
                                && tuple
                                    .elts()
                                    .slice(1..)
                                    .iter()
                                    .all(ast::Expr::is_none_literal_expr))
                            .then(|| tuple.elts().at(0))
                        } else {
                            Some(sub.slice())
                        }
                    }
                    _ => None,
                })
                .ok_or_else(|| {
                    graph.modules[module].diagnostic(
                        &annotation,
                        "a context manager requires Iterator[T] or Generator[T, None, None]",
                    )
                })?;
            annotation_in_class(payload, graph, module, classes, types, owner)
                .map_err(|report| report.with_path(&graph.modules[module].path))?
        }
    };
    let Some(may_suppress) =
        suspension(function.node(), element != Type::None).filter(|_| !function.node().is_async())
    else {
        return Err(graph.modules[module].diagnostic(&function.node(),
            "a context manager requires one matching yield on each successful path and checked cleanup"));
    };
    let handle = if element == Type::None && !may_suppress {
        Type::GeneratorContext
    } else {
        let Type::Tuple(item) = types.tuple(vec![element]) else {
            unreachable!()
        };
        Type::YieldingContext { item, may_suppress }
    };
    let range = function
        .node()
        .returns()
        .map_or(function.node().name().range(), |node| node.range());
    function.void_frame(range, true);
    Ok(Some(handle))
}

/// A nested with can suppress an injected exception. Carry that fact to
/// the consumer so assignments after a throwing operation are not assumed.
fn suspension(method: ast::StmtFunctionDef<'_>, has_value: bool) -> Option<bool> {
    use ruff_python_ast::visitor::{Visitor, walk_expr, walk_stmt};
    struct HasYield(bool);
    impl<'a> Visitor<'a> for HasYield {
        fn visit_expr(&mut self, expr: ast::Expr<'a>) {
            if matches!(
                expr.classify(),
                ast::ExprKind::Yield(_) | ast::ExprKind::YieldFrom(_)
            ) {
                self.0 = true;
            } else {
                walk_expr(self, expr.classify());
            }
        }
    }
    fn yields(stmt: ast::Stmt<'_>, has_value: bool) -> bool {
        matches!(stmt.classify(), ast::StmtKind::Expr(stmt) if matches!(&stmt.value().classify(), ast::ExprKind::Yield(y) if y.value().is_some() == has_value))
    }
    fn none(body: ast::Suite<'_>) -> bool {
        let mut has = HasYield(false);
        has.visit_body(body);
        !has.0
    }
    fn prelude(body: ast::Suite<'_>, has_value: bool) -> bool {
        match body {
            items0
                if let Some((rest, (y, ast::StmtKind::Return(ret)))) = items0
                    .split_last_chunk()
                    .map(|(tail, [node0, node1])| (tail, (node0, node1.classify())))
                    && yields(y, has_value)
                    && ret.value().is_none() =>
            {
                prelude(rest, has_value)
            }
            _ => body.iter().enumerate().all(|(index, stmt)| {
                if let ast::StmtKind::If(branch) = stmt.classify() {
                    prelude(branch.body(), has_value)
                        && branch
                            .elif_else_clauses()
                            .iter()
                            .all(|clause| prelude(clause.body(), has_value))
                } else {
                    none(body.slice(index..=index))
                }
            }),
        }
    }
    // A return in finally can suppress a thrown body error. That would require
    // making an otherwise terminating with statement fall through.
    struct NonlocalExit(bool);
    impl<'a> Visitor<'a> for NonlocalExit {
        fn visit_stmt(&mut self, stmt: ast::Stmt<'a>) {
            if matches!(stmt.classify(), ast::StmtKind::Return(_)) {
                self.0 = true;
            } else if !matches!(
                stmt.classify(),
                ast::StmtKind::FunctionDef(_) | ast::StmtKind::ClassDef(_)
            ) {
                walk_stmt(self, stmt.classify());
            }
        }
    }
    fn cleanup(body: ast::Suite<'_>) -> bool {
        let mut exit = NonlocalExit(false);
        exit.visit_body(body);
        !exit.0 && none(body)
    }
    // A successful entry suspends along a single chain of protected
    // regions. The ordinary with/try lowering already owns cleanup order
    // and exception injection. Here we only prove the yield shape and
    // propagate possible suppression back out to the caller.
    fn region(body: ast::Suite<'_>, has_value: bool) -> Option<bool> {
        let (last, setup) = body.split_last()?;
        if !prelude(setup, has_value) {
            return None;
        }
        match last.classify() {
            ast::StmtKind::With(block)
                if !block.is_async()
                    && block.items().iter().all(|item| {
                        let mut has = HasYield(false);
                        has.visit_expr(item.context_expr());
                        if let Some(target) = &item.optional_vars() {
                            has.visit_expr(*target);
                        }
                        !has.0
                    }) =>
            {
                region(block.body(), has_value)?;
                Some(true)
            }
            ast::StmtKind::Try(t)
                if !t.handlers().iter().any(|handler| handler.is_star())
                    && cleanup(t.finalbody())
                    && cleanup(t.orelse()) =>
            {
                let mut may_suppress = region(t.body(), has_value)?;
                for handler in t.handlers() {
                    let mut has = HasYield(false);
                    if let Some(ty) = &handler.type_() {
                        has.visit_expr(*ty);
                    }
                    if has.0 || !cleanup(handler.body()) {
                        return None;
                    }
                    may_suppress |= !matches!(
                        handler.body().last().map(|node| node.classify()),
                        Some(ast::StmtKind::Raise(_))
                    );
                }
                Some(may_suppress)
            }
            _ => yields(last, has_value).then_some(false),
        }
    }
    region(method.body(), has_value)
}

pub(super) fn op(op: Op, ty: Type, args: Vec<Expr>) -> Expr {
    Expr {
        ty,
        kind: ExprKind::Builtin(Builtin::process(op), args),
    }
}

pub(super) type Protected<'a> = std::ops::ControlFlow<bool, &'a mut Vec<Statement>>;

/// Each acquisition opens its checked protected suite after a successful enter.
/// The next acquisition (or the user suite) goes after its target binding.
pub(super) fn with_items<C, I: IntoIterator, E>(
    scope: &mut C,
    items: I,
    mut enter: impl for<'s> FnMut(
        &mut C,
        I::Item,
        &'s mut Vec<Statement>,
    ) -> StdResult<Protected<'s>, E>,
    body: impl FnOnce(&mut C, &mut Vec<Statement>) -> StdResult<bool, E>,
) -> StdResult<statements::Block, E> {
    let mut statements = Vec::new();
    let mut protected = &mut statements;
    for item in items {
        protected = match enter(scope, item, protected)? {
            Protected::Continue(suite) => suite,
            Protected::Break(falls) => return Ok((statements, falls)),
        };
    }
    let falls = body(scope, protected)?;
    Ok((statements, falls))
}

pub(super) fn finish(protected: &mut Vec<Statement>, (body, falls): statements::Block) -> bool {
    if protected.is_empty() {
        *protected = body;
    } else {
        protected.extend(body);
    }
    falls
}

/// Return the protected checked suite in the operation just appended.
fn open(enclosing: &mut Vec<Statement>, region: Statement) -> &mut Vec<Statement> {
    match enclosing.push_mut(region) {
        Statement::Scope { body, .. } | Statement::Try { body, .. } => body,
        _ => unreachable!("a checked manager opens a scope or try block"),
    }
}

pub(super) fn enter_native(
    enclosing: &mut Vec<Statement>,
    enter: Vec<Statement>,
    binding: Vec<Statement>,
    handlers: Vec<ir::ExceptHandler>,
    exit: Statement,
    clear: Vec<usize>,
) -> &mut Vec<Statement> {
    let acquired = if clear.is_empty() {
        enclosing.extend(enter);
        enclosing
    } else {
        open(enclosing, Statement::Scope { body: enter, clear })
    };
    open(
        acquired,
        Statement::Try {
            body: binding,
            handlers,
            orelse: Vec::new(),
            finalbody: vec![exit],
        },
    )
}

impl Checker<'_> {
    /// Only direct, synchronous () -> None callbacks have the required ABI.
    /// Capturing an owner of the stack would introduce an invisible record cycle.
    pub(super) fn exit_stack_method(
        &mut self,
        stack: Expr,
        name: &str,
        call: ast::ExprCall<'_>,
    ) -> Result<Expr, String> {
        if name == "close" && call.arguments().is_empty() {
            return Ok(op(Op::ExitStackClose, Type::None, vec![stack]));
        }
        if name == "__exit__"
            && call.arguments().keywords().is_empty()
            && call.arguments().args().len() == 3
        {
            // Only callback() registrations are admitted. Their wrappers cannot
            // suppress an exception, but every argument must still be evaluated
            // before cleanup, and remain alive until the last callback returns.
            let mut scope = calls::ArgumentScope::default();
            let stack = scope.hold(self, stack);
            for (arg, ty) in call.arguments().args().iter().zip([
                Type::ExceptionClass,
                Type::Exception,
                Type::ExceptionTraceback,
            ]) {
                let value = self.expr_expected(arg, self.types.optional(ty))?;
                scope.hold(self, value);
            }
            scope.clear.reverse();
            scope.body.push(Statement::Expr(op(
                Op::ExitStackClose,
                Type::None,
                vec![stack],
            )));
            return Ok(scope.finish(Expr::boolean(false)));
        }
        if name != "callback" || !call.arguments().keywords().is_empty() {
            return Err(self.unsupported_builtin("contextlib.ExitStack method", &call));
        }
        let Some([arg]) = call.arguments().args().as_array() else {
            return Err(self.unsupported_builtin("ExitStack.callback arguments", &call));
        };
        let callback = self.expr(arg)?;
        let direct = match &callback.kind {
            ExprKind::Builtin(Builtin::StaticFunction(id), _) => {
                !self.classes.contexts.contains_key(id) && !self.classes.cached.contains_key(id)
            }
            ExprKind::Callable {
                receiver: Some(receiver),
                function,
            } if !self.classes.contexts.contains_key(function)
                && !self.classes.cached.contains_key(function) =>
            {
                matches!(receiver.ty, Type::Class(id)
                    if self.types.concrete_subclasses(id).is_empty()
                    && self.classes.fields[id].iter().all(|ty| matches!(ty,
                        Type::None | Type::Int | Type::Str | Type::Bool | Type::Float)))
            }
            _ => false,
        };
        if !direct
            || !matches!(self.types.signature(callback.ty),
            Some((params, Type::None)) if params.is_empty())
        {
            return Err(self.unsupported_builtin("ExitStack.callback target", &arg));
        }
        Ok(op(Op::ExitStackPush, callback.ty, vec![stack, callback]))
    }

    pub(super) fn inherits_context_enter(&self, class: usize) -> bool {
        let decl = &self.classes.declarations.definitions[class];
        decl.context_manager
            && !self.classes.has_concrete_subclasses(class)
            && !decl.concrete_methods.contains("__enter__")
            && !decl.abstract_methods.contains("__enter__")
            && !decl.static_bindings.contains_key("__enter__")
            && !decl.fields.iter().any(|field| field.name == "__enter__")
    }

    /// Preserve all three exit arguments when their annotations distinguish
    /// the opaque class and traceback views from the exception itself.
    pub(super) fn context_scope(
        &mut self,
        out: &mut Vec<Statement>,
        item: ast::WithItem<'_>,
        remaining: ast::NodeList<'_, ast::kind::WithItem>,
        body: ast::Suite<'_>,
        class: usize,
        manager: Expr,
    ) -> Result<(), String> {
        use ruff_python_ast::visitor::{Visitor, walk_expr};
        struct Metadata<'a> {
            ty: Option<&'a str>,
            traceback: Option<&'a str>,
            used: bool,
        }
        impl<'a> Visitor<'a> for Metadata<'_> {
            fn visit_expr(&mut self, expr: ast::Expr<'a>) {
                if let ast::ExprKind::Name(n) = expr.classify()
                    && (Some(n.id()) == self.ty || Some(n.id()) == self.traceback)
                {
                    self.used = true;
                }
                walk_expr(self, expr.classify());
            }
        }
        let at = &item.context_expr();
        let decl = &self.classes.declarations.definitions[class];
        if self.classes.has_concrete_subclasses(class) || !decl.can_instantiate() {
            return Err(error(
                self.source,
                at,
                "context manager requires a concrete leaf class",
            ));
        }
        let method = |name: &str, arity: usize| {
            let ctx = self.classes.methods[class].get(name)?.method?;
            let f = &self.classes.declarations.definitions[ctx.class].methods[ctx.index];
            (ctx.kind(self.classes.declarations) == crate::classes::MethodKind::Instance
                && !f.node().is_async()
                && f.node().parameters().len() == arity
                && f.node()
                    .parameters()
                    .iter_positionals()
                    .take_while(|p| p.is_positional_only())
                    .count()
                    + f.node().parameters().iter_positional_or_keyword().count()
                    == arity)
                .then_some(f)
        };
        let Some(exit) = method("__exit__", 4) else {
            return Err(error(
                self.source,
                at,
                "expected __exit__(self, exc_type, exc_value, traceback)",
            ));
        };
        let signature = &self.classes.methods[class]["__exit__"].params;
        let typed = |index: usize, ty| {
            signature
                .get(index)
                .is_some_and(|p| p.ty == self.types.optional(ty))
        };
        let has_type = typed(1, Type::ExceptionClass);
        let has_traceback = typed(3, Type::ExceptionTraceback);
        let mut params = exit.node().parameters().iter_non_variadic().skip(1);
        let mut meta = Metadata {
            ty: (!has_type).then_some(params.next().unwrap().name().as_str()),
            traceback: (!has_traceback).then_some(params.nth(1).unwrap().name().as_str()),
            used: false,
        };
        meta.visit_body(exit.node().body());
        if meta.used {
            return Err(error(
                self.source,
                at,
                "context exit cannot inspect exception type or traceback",
            ));
        }
        let default_entry = self.inherits_context_enter(class);
        if !default_entry && method("__enter__", 1).is_none() {
            return Err(error(self.source, at, "expected __enter__(self)"));
        }

        let saved = self.hidden(manager.ty);
        let failed = self.hidden(Type::Bool);
        let exc = self.hidden(Type::Exception);
        let mut setup = vec![
            Statement::Assign(saved, manager),
            Statement::Assign(failed, Expr::boolean(false)),
        ];
        let entered = if default_entry {
            self.local(saved)
        } else {
            self.record_primitive(self.local(saved), "__enter__", &[], at)?
        };
        if let Some(target) = &item.optional_vars() {
            if !target.is_name_expr() {
                return Err(error(
                    self.source,
                    target,
                    "with targets must be local names",
                ));
            }
            self.assign(*target, entered, Some(&mut setup))?;
        } else if !default_entry {
            setup.push(Statement::Expr(entered));
        }
        let optional = self.types.optional(Type::Exception);
        let absent = self.coerce(Expr::none(), optional, at)?;
        let raised = self.coerce(self.local(exc), optional, at)?;
        let normal = self.record_primitive(
            self.local(saved),
            "__exit__",
            &[Expr::none(), absent, Expr::none()],
            at,
        )?;
        let metadata = |present, ty| {
            if present {
                Expr {
                    ty,
                    kind: ExprKind::Builtin(Builtin::RecordView, vec![self.local(exc)]),
                }
            } else {
                Expr::none()
            }
        };
        let throwing = self.record_primitive(
            self.local(saved),
            "__exit__",
            &[
                metadata(has_type, Type::ExceptionClass),
                raised,
                metadata(has_traceback, Type::ExceptionTraceback),
            ],
            at,
        )?;
        let suppress = self.test_truth(throwing, at)?;
        let protected = self.suppressed_with_body(remaining, body)?;
        // Mark before dispatch so an exception raised by __exit__ replaces
        // the original and never triggers a second cleanup.
        enter_native(
            out,
            setup,
            protected,
            vec![ir::ExceptHandler {
                matcher: ir::ExceptionMatcher::Any,
                name: Some(exc),
                body: vec![
                    Statement::Assign(failed, Expr::boolean(true)),
                    Statement::If(suppress, vec![], vec![Statement::Raise(None)]),
                ],
            }],
            Statement::If(self.local(failed), vec![], vec![Statement::Expr(normal)]),
            vec![saved, failed],
        );
        Ok(())
    }

    pub(super) fn null_context(&mut self, call: ast::ExprCall<'_>) -> Result<Expr, String> {
        let value = match (
            &call.arguments().args().slice(..),
            &call.arguments().keywords().slice(..),
        ) {
            (items0, items1)
                if let Some([]) = items0.as_array()
                    && let Some([]) = items1.as_array() =>
            {
                Expr::none()
            }
            (items0, items1)
                if let Some([arg]) = items0.as_array()
                    && let Some([]) = items1.as_array() =>
            {
                self.expr(arg)?
            }
            (items0, items1)
                if let Some([]) = items0.as_array()
                    && let Some([kw]) = items1.as_array()
                    && kw.arg().as_deref() == Some("enter_result") =>
            {
                self.expr(kw.value())?
            }
            _ => return Err(self.unsupported_builtin("contextlib.nullcontext arguments", &call)),
        };
        if value.ty == Type::Unrepresented {
            return Err(self.unsupported_builtin("contextlib.nullcontext result", &call));
        }
        let ty = self.types.tuple(vec![value.ty]);
        let Type::Tuple(id) = ty else { unreachable!() };
        let record = Expr {
            ty,
            kind: ExprKind::Tuple(vec![value]),
        };
        Ok(Expr {
            ty: Type::NullContext(id),
            kind: ExprKind::Builtin(Builtin::RecordView, vec![record]),
        })
    }

    pub(super) fn null_result(&self, manager: Expr) -> Expr {
        let Type::NullContext(id) = manager.ty else {
            unreachable!()
        };
        let record = Expr {
            ty: Type::Tuple(id),
            kind: ExprKind::Builtin(Builtin::RecordView, vec![manager]),
        };
        Expr {
            ty: self.types.fields(record.ty).unwrap()[0],
            kind: ExprKind::Field(Box::new(record), 0),
        }
    }

    pub(super) fn enter_null_context<'s>(
        &mut self,
        out: &'s mut Vec<Statement>,
        item: ast::WithItem<'_>,
        manager: Expr,
    ) -> Result<&'s mut Vec<Statement>, String> {
        // Retain the manager even without an as-target. Its synchronous
        // exit returns None, so exceptions propagate through the scope.
        let slot = self.hidden(manager.ty);
        let mut body = vec![Statement::Assign(slot, manager)];
        if let Some(target) = &item.optional_vars() {
            let result = self.null_result(self.local(slot));
            self.store_value(*target, result, None, Some(&mut body))?;
        }
        Ok(open(
            out,
            Statement::Scope {
                body,
                clear: vec![slot],
            },
        ))
    }

    pub(super) fn enter_generator_context<'s>(
        &mut self,
        out: &'s mut Vec<Statement>,
        item: ast::WithItem<'_>,
        manager: Expr,
    ) -> Result<&'s mut Vec<Statement>, String> {
        let slot = self.hidden(manager.ty);
        let mut protected = Vec::new();
        let entered = if let Type::YieldingContext { item, .. } = manager.ty {
            let element = self.types.fields(Type::Tuple(item)).unwrap()[0];
            op(Op::GeneratorTake, element, vec![self.local(slot)])
        } else {
            Expr::none()
        };
        if let Some(target) = &item.optional_vars() {
            self.assign(*target, entered, Some(&mut protected))?;
        } else if matches!(manager.ty, Type::YieldingContext { .. }) {
            protected.push(Statement::Expr(entered));
        }
        let exception = self.hidden(Type::Exception);
        let handled = op(
            Op::ContextThrow,
            Type::Bool,
            vec![self.local(slot), self.local(exception)],
        );
        Ok(enter_native(
            out,
            vec![
                Statement::Assign(slot, manager),
                Statement::Expr(op(Op::ContextEnter, Type::None, vec![self.local(slot)])),
            ],
            protected,
            vec![ir::ExceptHandler {
                matcher: ir::ExceptionMatcher::Categories(vec![0]),
                name: Some(exception),
                body: vec![Statement::If(handled, vec![], vec![Statement::Raise(None)])],
            }],
            Statement::Expr(op(Op::ContextExit, Type::None, vec![self.local(slot)])),
            vec![slot],
        ))
    }

    // Each lexical entry saves its own binding, including None. Explicit
    // protocol calls are unsupported, so exits are always properly nested.
    pub(super) fn enter_redirect<'s>(
        &mut self,
        out: &'s mut Vec<Statement>,
        item: ast::WithItem<'_>,
        manager: Expr,
        stream: Type,
    ) -> Result<&'s mut Vec<Statement>, String> {
        let record = Expr {
            ty: self.types.tuple(vec![stream]),
            kind: ExprKind::Builtin(Builtin::RecordView, vec![manager]),
        };
        let target = self.hidden(stream);
        let old = self.stdout_value();
        let saved = self.hidden(old.ty);
        let set = |value| {
            Statement::Expr(Expr {
                ty: Type::None,
                kind: ExprKind::Builtin(Builtin::SysStdoutSet, vec![value]),
            })
        };
        let mut binding = Vec::new();
        if let Some(name) = &item.optional_vars() {
            self.assign(*name, self.local(target), Some(&mut binding))?;
        }
        Ok(enter_native(
            out,
            vec![
                Statement::Assign(
                    target,
                    Expr {
                        ty: stream,
                        kind: ExprKind::Field(Box::new(record), 0),
                    },
                ),
                Statement::Assign(saved, old),
                set(self.local(target)),
            ],
            binding,
            Vec::new(),
            set(self.local(saved)),
            vec![target, saved],
        ))
    }
}
