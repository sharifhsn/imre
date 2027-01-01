//! Enter and resume single-yield generator context managers through the same
//! finally lowering as sealed file and temporary-directory scopes.

use super::*;
use crate::ir::ProcessOperation as Op;

/// Distinct file handles can reuse a name if every access is dominated by
/// its own enter. Never split a binding observed between or after suites,
/// rebound inside a suite, or captured for a deferred read.
pub(super) fn independent_file_targets(stmts: &[ast::Stmt], name: &str) -> bool {
    use ruff_python_ast::visitor::{Visitor, walk_expr, walk_stmt};

    struct Uses<'a> {
        name: &'a str,
        inside: bool,
        valid: bool,
    }
    impl<'a> Visitor<'a> for Uses<'_> {
        fn visit_expr(&mut self, expr: &'a ast::Expr) {
            match expr {
                ast::Expr::Name(n) if n.id.as_str() == self.name => {
                    self.valid &= self.inside && n.ctx == ast::ExprContext::Load;
                }
                ast::Expr::Generator(_) | ast::Expr::Lambda(_) if self.inside => {
                    self.valid = false;
                }
                _ => walk_expr(self, expr),
            }
        }

        fn visit_stmt(&mut self, stmt: &'a ast::Stmt) {
            if !self.valid {
                return;
            }
            if self.inside && matches!(stmt, ast::Stmt::FunctionDef(_) | ast::Stmt::ClassDef(_)) {
                self.valid = false;
            } else if let ast::Stmt::With(block) = stmt
                && let [item] = block.items.as_slice()
                && let Some(ast::Expr::Name(n)) = item.optional_vars.as_deref()
                && n.id.as_str() == self.name
            {
                self.valid &= !self.inside;
                self.visit_expr(&item.context_expr);
                self.inside = true;
                self.visit_body(&block.body);
                self.inside = false;
            } else {
                walk_stmt(self, stmt);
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

pub(super) fn decorated(method: &ast::StmtFunctionDef, graph: &SourceGraph, module: usize) -> bool {
    matches!(method.decorator_list.as_slice(), [decorator]
        if graph.resolve(module, &decorator.expression) == Some(Binding::Intrinsic(Intrinsic::ContextManager)))
}

/// The source call constructs a suspended manager. Only entering it
/// executes the body. Its checked frame returns None independently of the
/// type of the value transferred at the single suspension point.
pub(super) fn prepare(
    function: &mut Cow<'_, ast::StmtFunctionDef>,
    graph: &SourceGraph,
    module: ModuleId,
    classes: &Classes,
    types: &Types,
    owner: Option<usize>,
) -> StdResult<Option<Type>, Report> {
    if !decorated(function, graph, module) {
        return Ok(None);
    }
    let element = match function.returns.as_deref() {
        None | Some(ast::Expr::NoneLiteral(_)) => Type::None,
        Some(annotation) => {
            let payload = annotation
                .as_subscript_expr()
                .and_then(|sub| match graph.resolve_type(module, &sub.value) {
                    Some(Binding::Intrinsic(Intrinsic::Iterator)) => Some(sub.slice.as_ref()),
                    Some(Binding::Intrinsic(Intrinsic::Named("typing.Generator"))) => {
                        if let Some(tuple) = sub.slice.as_tuple_expr() {
                            ((2..=3).contains(&tuple.elts.len())
                                && tuple.elts[1..].iter().all(ast::Expr::is_none_literal_expr))
                            .then(|| &tuple.elts[0])
                        } else {
                            Some(sub.slice.as_ref())
                        }
                    }
                    _ => None,
                })
                .ok_or_else(|| {
                    graph.modules[module].diagnostic(
                        annotation,
                        "a context manager requires Iterator[T] or Generator[T, None, None]",
                    )
                })?;
            annotation_in_class(payload, graph, module, classes, types, owner)
                .map_err(|report| report.with_path(&graph.modules[module].path))?
        }
    };
    let Some(may_suppress) =
        suspension(function, element != Type::None).filter(|_| !function.is_async)
    else {
        return Err(graph.modules[module].diagnostic(function.as_ref(),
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
        .returns
        .as_deref()
        .map_or(function.name.range(), Ranged::range);
    let function = function.to_mut();
    function.decorator_list.clear();
    function.returns = Some(Box::new(ast::Expr::NoneLiteral(ast::ExprNoneLiteral {
        range,
        node_index: ast::AtomicNodeIndex::NONE,
    })));
    Ok(Some(handle))
}

/// A nested with can suppress an injected exception. Carry that fact to
/// the consumer so assignments after a throwing operation are not assumed.
fn suspension(method: &ast::StmtFunctionDef, has_value: bool) -> Option<bool> {
    use ruff_python_ast::visitor::{Visitor, walk_expr, walk_stmt};
    struct HasYield(bool);
    impl<'a> Visitor<'a> for HasYield {
        fn visit_expr(&mut self, expr: &'a ast::Expr) {
            if matches!(expr, ast::Expr::Yield(_) | ast::Expr::YieldFrom(_)) {
                self.0 = true;
            } else {
                walk_expr(self, expr);
            }
        }
    }
    fn yields(stmt: &ast::Stmt, has_value: bool) -> bool {
        matches!(stmt, ast::Stmt::Expr(stmt) if matches!(&*stmt.value, ast::Expr::Yield(y) if y.value.is_some() == has_value))
    }
    fn none(body: &[ast::Stmt]) -> bool {
        let mut has = HasYield(false);
        has.visit_body(body);
        !has.0
    }
    fn prelude(body: &[ast::Stmt], has_value: bool) -> bool {
        match body {
            [rest @ .., y, ast::Stmt::Return(ret)]
                if yields(y, has_value) && ret.value.is_none() =>
            {
                prelude(rest, has_value)
            }
            _ => body.iter().all(|stmt| {
                if let ast::Stmt::If(branch) = stmt {
                    prelude(&branch.body, has_value)
                        && branch
                            .elif_else_clauses
                            .iter()
                            .all(|clause| prelude(&clause.body, has_value))
                } else {
                    none(std::slice::from_ref(stmt))
                }
            }),
        }
    }
    // A return in finally can suppress a thrown body error. That would require
    // making an otherwise terminating with statement fall through.
    struct NonlocalExit(bool);
    impl<'a> Visitor<'a> for NonlocalExit {
        fn visit_stmt(&mut self, stmt: &'a ast::Stmt) {
            if matches!(stmt, ast::Stmt::Return(_)) {
                self.0 = true;
            } else if !matches!(stmt, ast::Stmt::FunctionDef(_) | ast::Stmt::ClassDef(_)) {
                walk_stmt(self, stmt);
            }
        }
    }
    fn cleanup(body: &[ast::Stmt]) -> bool {
        let mut exit = NonlocalExit(false);
        exit.visit_body(body);
        !exit.0 && none(body)
    }
    // A successful entry suspends along a single chain of protected
    // regions. The ordinary with/try lowering already owns cleanup order
    // and exception injection. Here we only prove the yield shape and
    // propagate possible suppression back out to the caller.
    fn region(body: &[ast::Stmt], has_value: bool) -> Option<bool> {
        let (last, setup) = body.split_last()?;
        if !prelude(setup, has_value) {
            return None;
        }
        match last {
            ast::Stmt::With(block)
                if !block.is_async
                    && block.items.iter().all(|item| {
                        let mut has = HasYield(false);
                        has.visit_expr(&item.context_expr);
                        if let Some(target) = &item.optional_vars {
                            has.visit_expr(target);
                        }
                        !has.0
                    }) =>
            {
                region(&block.body, has_value)?;
                Some(true)
            }
            ast::Stmt::Try(t) if !t.is_star && cleanup(&t.finalbody) && cleanup(&t.orelse) => {
                let mut may_suppress = region(&t.body, has_value)?;
                for ast::ExceptHandler::ExceptHandler(handler) in &t.handlers {
                    let mut has = HasYield(false);
                    if let Some(ty) = &handler.type_ {
                        has.visit_expr(ty);
                    }
                    if has.0 || !cleanup(&handler.body) {
                        return None;
                    }
                    may_suppress |= !matches!(handler.body.last(), Some(ast::Stmt::Raise(_)));
                }
                Some(may_suppress)
            }
            _ => yields(last, has_value).then_some(false),
        }
    }
    region(&method.body, has_value)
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
        call: &ast::ExprCall,
    ) -> Result<Expr, String> {
        if name == "close" && call.arguments.is_empty() {
            return Ok(op(Op::ExitStackClose, Type::None, vec![stack]));
        }
        if name == "__exit__"
            && call.arguments.keywords.is_empty()
            && call.arguments.args.len() == 3
        {
            // Only callback() registrations are admitted. Their wrappers cannot
            // suppress an exception, but every argument must still be evaluated
            // before cleanup, and remain alive until the last callback returns.
            let mut scope = calls::ArgumentScope::default();
            let stack = scope.hold(self, stack);
            for (arg, ty) in call.arguments.args.iter().zip([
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
        if name != "callback" || !call.arguments.keywords.is_empty() {
            return Err(self.unsupported_builtin("contextlib.ExitStack method", call));
        }
        let [arg] = call.arguments.args.as_ref() else {
            return Err(self.unsupported_builtin("ExitStack.callback arguments", call));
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
            return Err(self.unsupported_builtin("ExitStack.callback target", arg));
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
        item: &ast::WithItem,
        remaining: &[ast::WithItem],
        body: &[ast::Stmt],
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
            fn visit_expr(&mut self, expr: &'a ast::Expr) {
                if let ast::Expr::Name(n) = expr
                    && (Some(n.id.as_str()) == self.ty || Some(n.id.as_str()) == self.traceback)
                {
                    self.used = true;
                }
                walk_expr(self, expr);
            }
        }
        let at = &item.context_expr;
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
                && !f.is_async
                && f.parameters.len() == arity
                && f.parameters.posonlyargs.len() + f.parameters.args.len() == arity)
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
        let mut params = exit.parameters.iter_non_variadic_params().skip(1);
        let mut meta = Metadata {
            ty: (!has_type).then_some(params.next().unwrap().name().as_str()),
            traceback: (!has_traceback).then_some(params.nth(1).unwrap().name().as_str()),
            used: false,
        };
        meta.visit_body(&exit.body);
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
        if let Some(target) = &item.optional_vars {
            if !target.is_name_expr() {
                return Err(error(
                    self.source,
                    target.as_ref(),
                    "with targets must be local names",
                ));
            }
            self.assign(target, entered, Some(&mut setup))?;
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

    pub(super) fn null_context(&mut self, call: &ast::ExprCall) -> Result<Expr, String> {
        let value = match (&call.arguments.args[..], &call.arguments.keywords[..]) {
            ([], []) => Expr::none(),
            ([arg], []) => self.expr(arg)?,
            ([], [kw]) if kw.arg.as_deref() == Some("enter_result") => self.expr(&kw.value)?,
            _ => return Err(self.unsupported_builtin("contextlib.nullcontext arguments", call)),
        };
        if value.ty == Type::Unrepresented {
            return Err(self.unsupported_builtin("contextlib.nullcontext result", call));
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
        item: &ast::WithItem,
        manager: Expr,
    ) -> Result<&'s mut Vec<Statement>, String> {
        // Retain the manager even without an as-target. Its synchronous
        // exit returns None, so exceptions propagate through the scope.
        let slot = self.hidden(manager.ty);
        let mut body = vec![Statement::Assign(slot, manager)];
        if let Some(target) = &item.optional_vars {
            let result = self.null_result(self.local(slot));
            self.store_value(target, result, None, Some(&mut body))?;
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
        item: &ast::WithItem,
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
        if let Some(target) = &item.optional_vars {
            self.assign(target, entered, Some(&mut protected))?;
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
        item: &ast::WithItem,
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
        if let Some(name) = &item.optional_vars {
            self.assign(name, self.local(target), Some(&mut binding))?;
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
