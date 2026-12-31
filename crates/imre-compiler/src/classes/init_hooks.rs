//! Prove field initialization by a virtual method without exposing a partial instance.

use super::*;

#[derive(Clone, Default)]
pub(crate) struct Hook {
    pub(super) initialized: HashSet<String>,
    /// Empty for a value-producing hook that never observes the receiver.
    pub(super) writes: Vec<String>,
}

pub(crate) type Hooks = HashMap<String, Hook>;

/// Recognize an ordinary, argument-free call on the initializer's receiver.
pub(super) fn called_method<'a>(statement: &'a ast::Stmt, receiver: &str) -> Option<&'a str> {
    let ast::Stmt::Expr(stmt) = statement else {
        return None;
    };
    receiver_call(&stmt.value, receiver, false)
}

/// An argument-free chain can consume a freshly returned value without sharing the receiver.
pub(super) fn receiver_call<'a>(
    expression: &'a ast::Expr,
    receiver: &str,
    allow_chain: bool,
) -> Option<&'a str> {
    let ast::Expr::Call(call) = expression else {
        return None;
    };
    let ast::Expr::Attribute(attr) = &*call.func else {
        return None;
    };
    if !call.arguments.is_empty() {
        return None;
    }
    if matches!(&*attr.value, ast::Expr::Name(name) if name.id == receiver) {
        Some(attr.attr.as_str())
    } else if allow_chain {
        receiver_call(&attr.value, receiver, true)
    } else {
        None
    }
}

/// Class and static calls never pass the unfinished object. Preserve the descriptor
/// requirement through inheritance, even if an override is otherwise unused.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum ReadMode {
    Attribute,
    Instance(usize),
    CallGraph,
    Static(usize),
    Class(usize),
}

/// Read obligations survive inheritance. Only fields available at every
/// call site may be used by a later override.
#[derive(Clone)]
pub(crate) struct ReadHook {
    pub(super) mode: ReadMode,
    pub(super) fields: HashSet<String>,
}

struct Reads<'a, 'b> {
    receiver: &'b str,
    names: HashSet<&'a str>,
}

impl<'a> Visitor<'a> for Reads<'a, '_> {
    fn visit_expr(&mut self, expr: &'a ast::Expr) {
        if let Some(name) = receiver_field(expr, self.receiver) {
            self.names.insert(name);
        }
        walk_expr(self, expr);
    }
}

/// A complete base can still run before a derived layout is initialized.
/// Revalidate every read through the derived descriptor before allowing it.
pub(super) fn tail_exposes<'a>(
    tail: &'a [ast::Stmt],
    receiver: &'a str,
    initialized: &HashSet<&'a str>,
    mut allow: impl FnMut(&str) -> bool,
) -> bool {
    let mut reads = Reads {
        receiver,
        names: HashSet::new(),
    };
    reads.visit_body(tail);
    let mut safe = initialized.clone();
    for name in reads.names {
        if !safe.contains(name) && allow(name) {
            safe.insert(name);
        }
    }
    let mut exposed = SelfUse(receiver, None, &safe);
    exposed.visit_body(tail);
    exposed.1.is_some()
}

/// A call used to compute a field can take ordinary arguments if the
/// receiver cannot reach them. Leave evaluation and dispatch to the caller.
pub(super) fn value_call<'a>(
    value: &'a ast::Expr,
    receiver: &str,
    initializer: &ast::StmtFunctionDef,
    initialized: &HashSet<&str>,
    declared: &HashSet<&str>,
) -> Option<(&'a str, usize)> {
    let ast::Expr::Call(call) = value else {
        return None;
    };
    let name = receiver_field(&call.func, receiver)?;
    if name.starts_with("__")
        || call.arguments.args.is_empty()
        || !call.arguments.keywords.is_empty()
    {
        return None;
    }
    let parameter = |expr: &ast::Expr| {
        matches!(expr, ast::Expr::Name(n)
            if n.id != receiver && initializer.parameters.iter_non_variadic_params()
                .skip(1).any(|p| p.name().as_str() == n.id.as_str()))
    };
    for arg in call.arguments.args.iter() {
        if !parameter(arg)
            && !receiver_field(arg, receiver)
                .is_some_and(|n| declared.contains(n) && initialized.contains(n))
            && !arg.is_literal_expr()
            && !matches!(arg, ast::Expr::BoolOp(op)
            if op.op == ast::BoolOp::Or && matches!(&op.values[..], [first, ast::Expr::Tuple(t)]
                if parameter(first) && t.elts.is_empty()))
        {
            return None;
        }
    }
    Some((name, call.arguments.args.len()))
}

/// A class or static factory may consume the initializer's locals without observing
/// the receiver. Prove every argument read and the descriptor on each
/// implementation. The normal call binder checks keyword names and order.
pub(super) fn factory_call(
    value: &ast::Expr,
    receiver: &str,
    initialized: &HashSet<&str>,
    record: &mut impl FnMut(&str, ReadMode, &HashSet<&str>) -> bool,
) -> bool {
    let Some(call) = value.as_call_expr() else {
        return false;
    };
    let Some(name) = receiver_field(&call.func, receiver) else {
        return false;
    };
    if name.starts_with("__")
        || call.arguments.keywords.iter().any(|kw| kw.arg.is_none())
        || !call
            .arguments
            .args
            .iter()
            .chain(call.arguments.keywords.iter().map(|kw| &kw.value))
            .all(|arg| {
                arg.is_literal_expr()
                    || matches!(arg, ast::Expr::Name(n) if n.id != receiver)
                    || receiver_field(arg, receiver)
                        .is_some_and(|field| initialized.contains(field))
            })
    {
        return false;
    }
    let n = call.arguments.args.len() + call.arguments.keywords.len();
    record(name, ReadMode::Static(n), initialized) || record(name, ReadMode::Class(n), initialized)
}

/// Resolve every receiver call at the actual class, including inherited
/// overrides. Only the original call's ready fields are available in the
/// whole graph. Recursive edges add no new permissions or guaranteed stores.
pub(super) fn safe_calls<'a>(
    entry: &str,
    fields: &HashSet<String>,
    method: impl Fn(&str) -> Option<&'a ast::StmtFunctionDef>,
) -> bool {
    let mut pending = vec![(entry.to_owned(), 0usize)];
    let mut seen = HashSet::new();
    while let Some((name, count)) = pending.pop() {
        if !seen.insert((name.clone(), count)) {
            continue;
        }
        let Some(body) = method(&name) else {
            return false;
        };
        let p = &body.parameters;
        let Some(first) = p.iter_non_variadic_params().next() else {
            return false;
        };
        if body.is_async
            || body.type_params.is_some()
            || !body.decorator_list.is_empty()
            || name.starts_with("__")
            || p.posonlyargs.len() + p.args.len() != p.len()
            || count >= p.len()
            || p.iter_non_variadic_params()
                .skip(count + 1)
                .any(|arg| !arg.default.as_deref().is_some_and(|e| e.is_literal_expr()))
        {
            return false;
        }
        let mut check = Calls {
            receiver: first.name().as_str(),
            fields,
            pending: &mut pending,
            safe: true,
        };
        check.visit_body(&body.body);
        if !check.safe {
            return false;
        }
    }
    true
}

struct Calls<'a> {
    receiver: &'a str,
    fields: &'a HashSet<String>,
    pending: &'a mut Vec<(String, usize)>,
    safe: bool,
}

impl<'a> Visitor<'a> for Calls<'_> {
    fn visit_stmt(&mut self, stmt: &'a ast::Stmt) {
        if matches!(stmt, ast::Stmt::FunctionDef(_) | ast::Stmt::ClassDef(_))
            && ast::helpers::any_over_body(
                std::slice::from_ref(stmt),
                |e| matches!(e, ast::Expr::Name(n) if n.id == self.receiver),
            )
        {
            self.safe = false;
            return;
        }
        ruff_python_ast::visitor::walk_stmt(self, stmt);
    }

    fn visit_expr(&mut self, expr: &'a ast::Expr) {
        if !self.safe {
            return;
        }
        if let ast::Expr::Call(call) = expr
            && let Some(name) = receiver_field(&call.func, self.receiver)
            && !self.fields.contains(name)
        {
            if !call.arguments.keywords.is_empty()
                || call
                    .arguments
                    .args
                    .iter()
                    .any(|arg| matches!(arg, ast::Expr::Starred(_)))
            {
                self.safe = false;
                return;
            }
            self.pending
                .push((name.to_owned(), call.arguments.args.len()));
            for arg in &call.arguments.args {
                self.visit_expr(arg);
            }
            return;
        }
        if let Some(name) = receiver_field(expr, self.receiver) {
            // A callback in a field is a value. A bound method can only
            // appear at the direct call above. Never drop a ready slot.
            self.safe = self.fields.contains(name)
                && matches!(expr, ast::Expr::Attribute(a) if a.ctx != ast::ExprContext::Del);
            return;
        }
        if match expr {
            ast::Expr::Name(n) => {
                n.id == self.receiver
                    || matches!(
                        n.id.as_str(),
                        "super"
                            | "__class__"
                            | "vars"
                            | "locals"
                            | "eval"
                            | "exec"
                            | "dir"
                            | "breakpoint"
                    )
            }
            ast::Expr::Attribute(a) => {
                matches!(a.attr.as_str(), "f_locals" | "currentframe" | "_getframe")
            }
            ast::Expr::Generator(_) | ast::Expr::Lambda(_) => ast::helpers::any_over_expr(
                expr,
                |e| matches!(e, ast::Expr::Name(n) if n.id == self.receiver),
            ),
            ast::Expr::Yield(_) | ast::Expr::YieldFrom(_) | ast::Expr::Await(_) => true,
            _ => false,
        } {
            self.safe = false;
            return;
        }
        walk_expr(self, expr);
    }
}

/// Check each declared implementation, including overrides that are omitted
/// from an individual entry's reachable method set. An abstract declaration
/// was separately checked to contain only a stub and cannot be instantiated.
pub(super) fn safe_reads(
    method: &ast::StmtFunctionDef,
    requirement: &ReadHook,
    decorator_checked: bool,
) -> bool {
    let params = &method.parameters;
    let arity = match requirement.mode {
        ReadMode::CallGraph => return false,
        ReadMode::Attribute => 1,
        ReadMode::Instance(n) | ReadMode::Class(n) => n + 1,
        ReadMode::Static(n) => n,
    };
    if method.is_async
        || method.type_params.is_some()
        || (!decorator_checked && !method.decorator_list.is_empty())
        || params.len() != arity
        || params.posonlyargs.len() + params.args.len() != params.len()
        || params
            .iter_non_variadic_params()
            .any(|p| p.default.is_some())
    {
        return false;
    }
    if matches!(requirement.mode, ReadMode::Static(_) | ReadMode::Class(_)) {
        return decorator_checked;
    }
    let Some(first) = params.iter_non_variadic_params().next() else {
        return false;
    };
    let receiver = first.name().as_str();
    let fields = requirement.fields.iter().map(String::as_str).collect();
    let mut reads = SelfUse(receiver, None, &fields);
    reads.visit_body(&method.body);
    reads.1.is_none()
        && !ast::helpers::any_over_body(&method.body, |e| match e {
            ast::Expr::Name(n) => {
                matches!(
                    n.id.as_str(),
                    "super"
                        | "__class__"
                        | "vars"
                        | "locals"
                        | "eval"
                        | "exec"
                        | "dir"
                        | "breakpoint"
                )
            }
            ast::Expr::Attribute(a) => {
                a.ctx != ast::ExprContext::Load
                    || matches!(a.attr.as_str(), "f_locals" | "currentframe" | "_getframe")
            }
            ast::Expr::Lambda(_) | ast::Expr::Generator(_) => ast::helpers::any_over_expr(
                e,
                |inner| matches!(inner, ast::Expr::Name(n) if n.id.as_str() == receiver),
            ),
            ast::Expr::Yield(_) | ast::Expr::YieldFrom(_) | ast::Expr::Await(_) => true,
            _ => false,
        })
}

/// Literal factories cannot observe partial fields, publish self or invoke another override.
pub(super) fn returns_literal(method: &ast::StmtFunctionDef) -> bool {
    let [prefix @ .., ast::Stmt::Return(ret)] = method.body.as_slice() else {
        return false;
    };
    prefix.iter().all(|stmt| {
        matches!(stmt, ast::Stmt::Pass(_))
            || matches!(stmt, ast::Stmt::Expr(expr) if matches!(&*expr.value, ast::Expr::StringLiteral(_)))
    }) && ret.value.as_ref().is_some_and(|value| {
        !ast::helpers::any_over_expr(value, |expr| {
            !expr.is_literal_expr() && !matches!(expr, ast::Expr::Dict(_) | ast::Expr::List(_) | ast::Expr::Tuple(_) | ast::Expr::Set(_))
        })
    })
}

/// Recognize a narrow publication point while retaining the actual loop,
/// its assertions, and all child stores for ordinary checking and lowering.
pub(super) fn publishes_to_children(
    statement: &ast::Stmt,
    receiver: &str,
    ready: &HashSet<&str>,
) -> bool {
    let ast::Stmt::For(loop_) = statement else {
        return false;
    };
    let Some(child) = loop_.target.as_name_expr() else {
        return false;
    };
    let Some((ast::Stmt::Assign(store), checks)) = loop_.body.split_last() else {
        return false;
    };
    !loop_.is_async
        && loop_.orelse.is_empty()
        && child.id != receiver
        && receiver_field(&loop_.iter, receiver).is_some_and(|n| ready.contains(n))
        && checks
            .iter()
            .all(|stmt| matches!(stmt, ast::Stmt::Assert(_)))
        && !ast::helpers::any_over_body(checks, |e| {
            matches!(e,
            ast::Expr::Name(n) if n.ctx != ast::ExprContext::Load || n.id == receiver)
        })
        && matches!(store.targets.as_slice(), [target]
            if receiver_field(target, child.id.as_str()).is_some_and(|n| !n.starts_with("__")))
        && matches!(store.value.as_ref(), ast::Expr::Name(name) if name.id == receiver)
}

/// A new call supplies exactly the fields initialized at the call site.
/// An override must satisfy the original call, including its write set.
pub(super) enum Site<'a> {
    Call(&'a HashSet<String>),
    Override(&'a Hook),
}

/// Check the fields an initializer hook writes on a normal return.
fn writes(
    module: &SourceModule,
    method: &ast::StmtFunctionDef,
    kind: MethodKind,
    site: Site<'_>,
    binds: impl Fn(&ast::Expr) -> bool,
) -> Result<Vec<String>, String> {
    let (ready, inherited) = match site {
        Site::Call(fields) => (fields, None),
        Site::Override(parent) => (&parent.initialized, Some(parent)),
    };
    let Some(parameter) = method.parameters.iter_non_variadic_params().next() else {
        return Err(module.error(method, "an initializer hook requires a receiver"));
    };
    if kind != MethodKind::Instance
        || method.is_async
        || imre_ast::code_flags::is_generator(&method.body)
        || method.parameters.len() != 1
        || !method.decorator_list.is_empty()
    {
        return Err(module.error(
            method,
            "an initializer hook must be an ordinary receiver-only method",
        ));
    }
    if returns_literal(method) {
        return Ok(Vec::new());
    }
    if inherited.is_some_and(|hook| hook.writes.is_empty()) {
        return Err(module.error(
            method,
            "an initializer value hook must return a literal without observing self",
        ));
    }
    let receiver = parameter.name().as_str();
    let builtin_super = receiver != "super" && !module.bindings.contains_key("super");
    let mut initialized: HashSet<_> = ready.iter().map(String::as_str).collect();
    let mut fields = Vec::new();
    for stmt in &method.body {
        if matches!(stmt, ast::Stmt::Pass(_))
            || matches!(stmt, ast::Stmt::Expr(expr) if matches!(&*expr.value, ast::Expr::StringLiteral(_)))
        {
            continue;
        }
        if builtin_super {
            if let Some(parent) = inherited
                && let ast::Stmt::Expr(expr) = stmt
                && let ast::Expr::Call(call) = &*expr.value
                && call.arguments.is_empty()
                && super_method(call)
                    .is_some_and(|(attr, _)| attr.attr.as_str() == method.name.as_str())
            {
                fields.extend(parent.writes.iter().cloned());
                initialized.extend(parent.writes.iter().map(String::as_str));
                continue;
            }
            if ast::helpers::any_over_body(
                std::slice::from_ref(stmt),
                |expr| matches!(expr, ast::Expr::Call(call) if super_method(call).is_some()),
            ) {
                return Err(module.error(
                    stmt,
                    "a field initializer cannot read or expose the incomplete instance",
                ));
            }
        }
        // A loop can execute zero times. Only local work is allowed
        // inside it, with the same receiver-read checks as in __init__.
        if matches!(stmt, ast::Stmt::For(_) | ast::Stmt::While(_))
            && initializer_loop(stmt, receiver, &initialized, |_| false)
        {
            continue;
        }
        if let Some((targets, value)) = initializer_assignment(method, stmt) {
            // Prove the RHS before adding any target. Normal lowering
            // still evaluates it once and performs unpacking in order.
            let mut reads = SelfUse(receiver, None, &initialized);
            if !binds(value) {
                reads.visit_expr(value);
            }
            if let Some(expr) = reads.1 {
                return Err(module.error(
                    expr,
                    "a field initializer cannot read or expose the incomplete instance",
                ));
            }
            if ast::helpers::any_over_expr(value, |expr| {
                matches!(expr, ast::Expr::Name(n) if matches!(n.id.as_str(),
                    "vars" | "locals" | "eval" | "exec" | "super" | "__class__" | "breakpoint"))
            }) {
                return Err(module.error(
                    value,
                    "a field initializer cannot inspect the unfinished frame",
                ));
            }
            let mut flat = Vec::new();
            for target in targets {
                if ast::helpers::any_over_expr(target, |expr| matches!(expr, ast::Expr::Starred(_)))
                {
                    return Err(module.error(
                        target,
                        "a field initializer requires fixed unpacking targets",
                    ));
                }
                initializer_targets(target, &mut flat);
            }
            for target in flat {
                match target {
                    ast::Expr::Name(local) if local.id != receiver => {}
                    ast::Expr::Attribute(attr) if matches!(&*attr.value, ast::Expr::Name(n) if n.id == receiver) =>
                    {
                        fields.push(attr.attr.to_string());
                        initialized.insert(attr.attr.as_str());
                    }
                    _ => {
                        return Err(module.error(
                            target,
                            "a field initializer must assign locals or receiver fields",
                        ));
                    }
                }
            }
            continue;
        }
        if let Some(parent) = inherited {
            // Side effects and failures can observe fields initialized before this
            // call. On an exceptional exit no partially built instance is returned.
            let guarded_raise = matches!(stmt, ast::Stmt::If(branch)
                if branch.elif_else_clauses.is_empty()
                    && matches!(branch.body.as_slice(), [ast::Stmt::Raise(_)]));
            if guarded_raise || matches!(stmt, ast::Stmt::Expr(_) | ast::Stmt::Raise(_)) {
                let mut reads = SelfUse(receiver, None, &initialized);
                reads.visit_stmt(stmt);
                if let Some(expr) = reads.1 {
                    return Err(module.error(
                        expr,
                        "a field initializer cannot expose the incomplete instance",
                    ));
                }
                if matches!(stmt, ast::Stmt::Raise(_)) {
                    return Ok(parent.writes.clone());
                }
                continue;
            }
        }
        return Err(module.error(stmt, "a field initializer must write fields directly"));
    }
    fields.sort_unstable();
    if fields.is_empty() || fields.windows(2).any(|p| p[0] == p[1]) {
        return Err(module.error(
            method,
            "a field initializer must write each initialized field once",
        ));
    }
    Ok(fields)
}

/// Resolve the method in the actual layout; ordinary virtual dispatch remains in the emitted code.
pub(super) fn method_writes(
    graph: &SourceGraph,
    methods: &[super::ClassMethod],
    kinds: &[MethodKind],
    origins: &[DefinitionId],
    name: &str,
    site: Site<'_>,
    captures: &captures::Captures,
) -> Option<Result<Vec<String>, String>> {
    let i = methods.iter().position(|m| m.name.as_str() == name)?;
    Some(writes(
        &graph.modules[origins[i].module],
        &methods[i],
        kinds[i],
        site,
        |value| captures.binds(i, value),
    ))
}
