//! Enter and resume generator context managers through the same finally
//! lowering as sealed file and temporary-directory scopes. An exception from
//! the protected suite is injected at the suspended yield, where the manager's
//! own handlers and cleanup suites observe it and may replace or suppress it.

use super::*;
use crate::ir::ProcessOperation as Op;

pub(super) fn decorated(method: &ast::StmtFunctionDef, graph: &SourceGraph, module: usize) -> bool {
    matches!(method.decorator_list.as_slice(), [decorator]
        if graph.resolve(module, &decorator.expression) == Some(Binding::Intrinsic(Intrinsic::ContextManager)))
}

/// Whether the generator can finish normally after an exception is injected at
/// its yield, which makes the statement after its `with` reachable. Conservative:
/// a handler that does not end in `raise`, a jump out of a cleanup suite, or a
/// nested manager around the yield may each suppress the exception.
pub(super) fn may_suppress(body: &[ast::Stmt]) -> bool {
    use ruff_python_ast::visitor::{Visitor, walk_stmt};
    struct Jumps(bool);
    impl<'a> Visitor<'a> for Jumps {
        fn visit_stmt(&mut self, stmt: &'a ast::Stmt) {
            match stmt {
                ast::Stmt::Return(_) | ast::Stmt::Break(_) | ast::Stmt::Continue(_) => {
                    self.0 = true;
                }
                ast::Stmt::FunctionDef(_) | ast::Stmt::ClassDef(_) => {}
                _ => walk_stmt(self, stmt),
            }
        }
    }
    fn jumps(body: &[ast::Stmt]) -> bool {
        let mut jumps = Jumps(false);
        jumps.visit_body(body);
        jumps.0
    }
    let yields = imre_ast::code_flags::is_generator;
    body.iter().any(|stmt| match stmt {
        ast::Stmt::Try(protected) => {
            let handlers = || {
                protected.handlers.iter().map(|handler| {
                    let ast::ExceptHandler::ExceptHandler(handler) = handler;
                    &handler.body
                })
            };
            // A handler completes by falling off its end or by jumping out early.
            let caught = yields(&protected.body)
                && handlers()
                    .any(|body| !matches!(body.last(), Some(ast::Stmt::Raise(_))) || jumps(body));
            let discarded = jumps(&protected.finalbody)
                && (yields(&protected.body)
                    || yields(&protected.orelse)
                    || handlers().any(|body| yields(body)));
            caught
                || discarded
                || may_suppress(&protected.body)
                || handlers().any(|body| may_suppress(body))
                || may_suppress(&protected.orelse)
                || may_suppress(&protected.finalbody)
        }
        ast::Stmt::With(with) => yields(&with.body),
        ast::Stmt::If(branch) => {
            may_suppress(&branch.body)
                || branch
                    .elif_else_clauses
                    .iter()
                    .any(|clause| may_suppress(&clause.body))
        }
        ast::Stmt::For(loop_) => may_suppress(&loop_.body) || may_suppress(&loop_.orelse),
        ast::Stmt::While(loop_) => may_suppress(&loop_.body) || may_suppress(&loop_.orelse),
        ast::Stmt::Match(matched) => matched.cases.iter().any(|case| may_suppress(&case.body)),
        _ => false,
    })
}

/// The function whose frame this manager expression creates, if it is a direct call.
pub(super) fn frame_function(manager: &Expr) -> Option<usize> {
    match &manager.kind {
        ExprKind::Builtin(Builtin::Process(Op::ContextNew { function }, _), _) => Some(*function),
        ExprKind::Scope { value, .. } => frame_function(value),
        _ => None,
    }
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
        Statement::Scope { body, .. }
        | Statement::Try { body, .. }
        | Statement::With { body, .. } => body,
        _ => unreachable!("a checked manager opens a scope, try, or Python protocol region"),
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

pub(super) fn python_binding<B: unpacking::PatternBinder>(
    binder: &mut B,
    target: &ast::Expr,
) -> StdResult<ir::ContextBinding, B::Error> {
    let entered = binder.pattern_hidden(Type::PythonObject);
    let mut value = binder.pattern_local(entered);
    // Release the entered container after unpacking, before any individual target can suspend.
    if pattern_elements(target).is_some() {
        value = unpacking::take_pattern_temporary(value, entered);
    }
    let mut body = Vec::with_capacity(1);
    unpacking::bind_input(binder, target, value, None, &mut body)?;
    Ok(ir::ContextBinding {
        entered,
        body: vec![Statement::Scope {
            body,
            clear: vec![entered],
        }],
    })
}

pub(super) fn enter_python(
    enclosing: &mut Vec<Statement>,
    site: ir::ContextSite,
    manager: Expr,
    binding: Option<ir::ContextBinding>,
) -> &mut Vec<Statement> {
    open(
        enclosing,
        Statement::With {
            manager,
            site,
            binding,
            body: Vec::new(),
        },
    )
}

/// Enter the written Python managers in order and give their innermost region its checked suite.
pub(super) fn python_with<B: unpacking::PatternBinder>(
    binder: &mut B,
    source: &str,
    stmt: &ast::StmtWith,
    mut manager: impl FnMut(&mut B, &ast::Expr) -> StdResult<Expr, B::Error>,
    suite: impl FnOnce(&mut B, &[ast::Stmt], &mut Vec<Statement>) -> StdResult<bool, B::Error>,
) -> StdResult<statements::Block, B::Error> {
    with_items(
        binder,
        &stmt.items,
        |scope, item, protected| {
            let value = manager(scope, &item.context_expr)?;
            let binding = item
                .optional_vars
                .as_deref()
                .map(|target| python_binding(scope, target))
                .transpose()?;
            let site = registered::context_site(source, &item.context_expr, stmt.is_async);
            Ok(Protected::Continue(enter_python(
                protected, site, value, binding,
            )))
        },
        |scope, protected| {
            suite(scope, &stmt.body, protected)?;
            // A manager can suppress an exception from its protected suite.
            Ok(true)
        },
    )
}

impl Checker<'_> {
    pub(super) fn enter_generator_context<'s>(
        &mut self,
        out: &'s mut Vec<Statement>,
        item: &ast::WithItem,
        manager: Expr,
    ) -> Result<&'s mut Vec<Statement>, String> {
        let function = frame_function(&manager);
        let entered = function.and_then(|id| self.classes.context_items.get(&id).copied());
        // An unknown manager may suppress, as may one whose handlers can complete.
        let suppresses = function.is_none_or(|id| self.classes.suppressing_contexts.contains(&id));
        let slot = self.hidden(manager.ty);
        let mut protected = Vec::new();
        if let Some(target) = &item.optional_vars {
            let value = match entered {
                Some(element) => op(Op::GeneratorTake, element, vec![self.local(slot)]),
                None => Expr::none(),
            };
            self.assign(target, value, Some(&mut protected))?;
        }
        if suppresses {
            self.suppressed_exits.push(self.local_state());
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

    /// The `*args` storage of a fixed-layout manager whose `__exit__` returns
    /// None without reading its exception arguments, here and in each concrete
    /// subclass. Such an exit cannot suppress, so it runs like a finally suite.
    pub(super) fn closing_record(&self, class: usize) -> Option<Type> {
        let subclasses = self.types.concrete_subclasses(class).to_vec();
        let mut pack = None;
        for ty in std::iter::once(Type::Class(class)).chain(subclasses) {
            let Type::Class(class) = ty else {
                return None;
            };
            let methods = &self.classes.methods[class];
            let (enter, exit) = (methods.get("__enter__")?, methods.get("__exit__")?);
            let source = exit.method?;
            let declaration =
                &self.classes.declarations.definitions[source.class].methods[source.index];
            let rest = declaration.parameters.vararg.as_deref()?;
            let [_, storage] = exit.params.as_slice() else {
                return None;
            };
            if enter.params.len() != 1
                || enter.asynchronous
                || exit.asynchronous
                || exit.returns != Type::None
                || storage.kind != ParameterKind::Variadic
                || pack.is_some_and(|pack| pack != storage.ty)
                || reads_name(&declaration.body, rest.name.as_str())
            {
                return None;
            }
            pack = Some(storage.ty);
        }
        pack.filter(|pack| *pack != Type::None)
    }

    /// Enter before the protected region, bind the entered value inside it, and
    /// call the argument-blind `__exit__` on every way out.
    pub(super) fn enter_record_context<'s>(
        &mut self,
        out: &'s mut Vec<Statement>,
        item: &ast::WithItem,
        pack: Type,
        manager: Expr,
    ) -> Result<&'s mut Vec<Statement>, String> {
        let at = &item.context_expr;
        let slot = self.hidden(manager.ty);
        let enter = self.record_primitive(self.local(slot), "__enter__", &[], at)?;
        let mut statements = vec![Statement::Assign(slot, manager)];
        let mut protected = Vec::new();
        let mut clear = vec![slot];
        if let Some(target) = &item.optional_vars {
            if !matches!(&**target, ast::Expr::Name(_)) {
                return Err(error(
                    self.source,
                    target.as_ref(),
                    "with targets must be local names",
                ));
            }
            let entered = self.hidden(enter.ty);
            statements.push(Statement::Assign(entered, enter));
            self.assign(target, self.local(entered), Some(&mut protected))?;
            clear.push(entered);
        } else {
            statements.push(Statement::Expr(enter));
        }
        let rest = Expr {
            ty: pack,
            kind: ExprKind::List(Vec::new()),
        };
        let exit = self.record_primitive(self.local(slot), "__exit__", &[rest], at)?;
        Ok(enter_native(
            out,
            statements,
            protected,
            Vec::new(),
            Statement::Expr(exit),
            clear,
        ))
    }
}

/// Whether a suite mentions this name anywhere, nested scopes included.
fn reads_name(body: &[ast::Stmt], name: &str) -> bool {
    use ruff_python_ast::visitor::{Visitor, walk_expr};
    struct Mentions<'a>(&'a str, bool);
    impl<'a> Visitor<'a> for Mentions<'_> {
        fn visit_expr(&mut self, expr: &'a ast::Expr) {
            if matches!(expr, ast::Expr::Name(n) if n.id.as_str() == self.0) {
                self.1 = true;
            }
            walk_expr(self, expr);
        }
    }
    let mut mentions = Mentions(name, false);
    mentions.visit_body(body);
    mentions.1
}
