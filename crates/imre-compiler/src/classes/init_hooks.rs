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
pub(super) fn called_method<'a>(statement: ast::Stmt<'a>, receiver: &str) -> Option<&'a str> {
    let ast::StmtKind::Expr(stmt) = statement.classify() else {
        return None;
    };
    receiver_call(stmt.value(), receiver, false)
}

/// An argument-free chain can consume a freshly returned value without sharing the receiver.
pub(super) fn receiver_call<'a>(
    expression: ast::Expr<'a>,
    receiver: &str,
    allow_chain: bool,
) -> Option<&'a str> {
    let ast::ExprKind::Call(call) = expression.classify() else {
        return None;
    };
    let ast::ExprKind::Attribute(attr) = call.func().classify() else {
        return None;
    };
    if !call.arguments().is_empty() {
        return None;
    }
    if matches!(attr.value().classify(), ast::ExprKind::Name(name) if name.id() == receiver) {
        Some(attr.attr().as_str())
    } else if allow_chain {
        receiver_call(attr.value(), receiver, true)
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
    fn visit_expr(&mut self, expr: ast::Expr<'a>) {
        if let Some(name) = receiver_field(expr, self.receiver) {
            self.names.insert(name);
        }
        walk_expr(self, expr.classify());
    }
}

/// A complete base can still run before a derived layout is initialized.
/// Revalidate every read through the derived descriptor before allowing it.
pub(super) fn tail_exposes<'a>(
    tail: ast::Suite<'a>,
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
    value: ast::Expr<'a>,
    receiver: &str,
    initializer: ast::StmtFunctionDef<'_>,
    initialized: &HashSet<&str>,
    declared: &HashSet<&str>,
) -> Option<(&'a str, usize)> {
    let ast::ExprKind::Call(call) = value.classify() else {
        return None;
    };
    let name = receiver_field(call.func(), receiver)?;
    if name.starts_with("__")
        || call.arguments().args().is_empty()
        || !call.arguments().keywords().is_empty()
    {
        return None;
    }
    let parameter = |expr: ast::Expr<'_>| {
        matches!(expr.classify(), ast::ExprKind::Name(n)
            if n.id() != receiver && initializer.parameters().iter_non_variadic()
                .skip(1).any(|p| p.name().as_str() == n.id()))
    };
    for arg in call.arguments().args().iter() {
        if !parameter(arg)
            && !receiver_field(arg, receiver)
                .is_some_and(|n| declared.contains(n) && initialized.contains(n))
            && !arg.is_literal_expr()
            && !matches!(arg.classify(), ast::ExprKind::BoolOp(op)
            if op.op() == ast::BoolOp::Or && matches!(op.values().as_array().map(|[node0,node1]| (node0,node1.classify(),)), Some((first,ast::ExprKind::Tuple(t),))
                if parameter(first) && t.elts().is_empty()))
        {
            return None;
        }
    }
    Some((name, call.arguments().args().len()))
}

/// A class or static factory may consume the initializer's locals without observing
/// the receiver. Prove every argument read and the descriptor on each
/// implementation. The normal call binder checks keyword names and order.
pub(super) fn factory_call(
    value: ast::Expr<'_>,
    receiver: &str,
    initialized: &HashSet<&str>,
    record: &mut impl FnMut(&str, ReadMode, &HashSet<&str>) -> bool,
) -> bool {
    let Some(call) = value.as_call_expr() else {
        return false;
    };
    let Some(name) = receiver_field(call.func(), receiver) else {
        return false;
    };
    if name.starts_with("__")
        || call
            .arguments()
            .keywords()
            .iter()
            .any(|kw| kw.arg().is_none())
        || !call
            .arguments()
            .args()
            .iter()
            .chain(call.arguments().keywords().iter().map(|kw| kw.value()))
            .all(|arg| {
                arg.is_literal_expr()
                    || matches!(arg.classify(), ast::ExprKind::Name(n) if n.id() != receiver)
                    || receiver_field(arg, receiver)
                        .is_some_and(|field| initialized.contains(field))
            })
    {
        return false;
    }
    let n = call.arguments().args().len() + call.arguments().keywords().len();
    record(name, ReadMode::Static(n), initialized) || record(name, ReadMode::Class(n), initialized)
}

/// Resolve every receiver call at the actual class, including inherited
/// overrides. Only the original call's ready fields are available in the
/// whole graph. Recursive edges add no new permissions or guaranteed stores.
pub(super) fn safe_calls<'a>(
    entry: &str,
    fields: &HashSet<String>,
    method: impl Fn(&str) -> Option<ast::StmtFunctionDef<'a>>,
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
        let p = &body.parameters();
        let Some(first) = p.iter_non_variadic().next() else {
            return false;
        };
        if body.is_async()
            || body.type_params().is_some()
            || !body.decorator_list().is_empty()
            || name.starts_with("__")
            || p.iter_positionals().count() != p.len()
            || count >= p.len()
            || p.iter_non_variadic()
                .skip(count + 1)
                .any(|arg| !arg.default().is_some_and(|e| e.is_literal_expr()))
        {
            return false;
        }
        let mut check = Calls {
            receiver: first.name().as_str(),
            fields,
            pending: &mut pending,
            safe: true,
        };
        check.visit_body(body.body());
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
    fn visit_stmt(&mut self, stmt: ast::Stmt<'a>) {
        if matches!(
            stmt.classify(),
            ast::StmtKind::FunctionDef(_) | ast::StmtKind::ClassDef(_)
        ) && ast::helpers::any_over_stmt(
            stmt,
            |e| matches!(e.classify(), ast::ExprKind::Name(n) if n.id() == self.receiver),
        ) {
            self.safe = false;
            return;
        }
        ruff_python_ast::visitor::walk_stmt(self, stmt.classify());
    }

    fn visit_expr(&mut self, expr: ast::Expr<'a>) {
        if !self.safe {
            return;
        }
        if let ast::ExprKind::Call(call) = expr.classify()
            && let Some(name) = receiver_field(call.func(), self.receiver)
            && !self.fields.contains(name)
        {
            if !call.arguments().keywords().is_empty()
                || call
                    .arguments()
                    .args()
                    .iter()
                    .any(|arg| matches!(arg.classify(), ast::ExprKind::Starred(_)))
            {
                self.safe = false;
                return;
            }
            self.pending
                .push((name.to_owned(), call.arguments().args().len()));
            for arg in call.arguments().args() {
                self.visit_expr(arg);
            }
            return;
        }
        if let Some(name) = receiver_field(expr, self.receiver) {
            // A callback in a field is a value. A bound method can only
            // appear at the direct call above. Never drop a ready slot.
            self.safe = self.fields.contains(name)
                && matches!(expr.classify(), ast::ExprKind::Attribute(a) if a.ctx() != ast::ExprContext::Del);
            return;
        }
        if match expr.classify() {
            ast::ExprKind::Name(n) => {
                n.id() == self.receiver
                    || matches!(
                        n.id(),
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
            ast::ExprKind::Attribute(a) => {
                matches!(a.attr().as_str(), "f_locals" | "currentframe" | "_getframe")
            }
            ast::ExprKind::Generator(_) | ast::ExprKind::Lambda(_) => ast::helpers::any_over_expr(
                expr,
                |e| matches!(e.classify(), ast::ExprKind::Name(n) if n.id() == self.receiver),
            ),
            ast::ExprKind::Yield(_) | ast::ExprKind::YieldFrom(_) | ast::ExprKind::Await(_) => true,
            _ => false,
        } {
            self.safe = false;
            return;
        }
        walk_expr(self, expr.classify());
    }
}

/// Check each declared implementation, including overrides that are omitted
/// from an individual entry's reachable method set. An abstract declaration
/// was separately checked to contain only a stub and cannot be instantiated.
pub(super) fn safe_reads(
    method: ast::StmtFunctionDef<'_>,
    requirement: &ReadHook,
    decorator_checked: bool,
) -> bool {
    let params = &method.parameters();
    let arity = match requirement.mode {
        ReadMode::CallGraph => return false,
        ReadMode::Attribute => 1,
        ReadMode::Instance(n) | ReadMode::Class(n) => n + 1,
        ReadMode::Static(n) => n,
    };
    if method.is_async()
        || method.type_params().is_some()
        || (!decorator_checked && !method.decorator_list().is_empty())
        || params.len() != arity
        || params.iter_positionals().count() != params.len()
        || params.iter_non_variadic().any(|p| p.default().is_some())
    {
        return false;
    }
    if matches!(requirement.mode, ReadMode::Static(_) | ReadMode::Class(_)) {
        return decorator_checked;
    }
    let Some(first) = params.iter_non_variadic().next() else {
        return false;
    };
    let receiver = first.name().as_str();
    let fields = requirement.fields.iter().map(String::as_str).collect();
    let mut reads = SelfUse(receiver, None, &fields);
    reads.visit_body(method.body());
    reads.1.is_none()
        && !ast::helpers::any_over_body(method.body(), |e| match e.classify() {
            ast::ExprKind::Name(n) => {
                matches!(
                    n.id(),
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
            ast::ExprKind::Attribute(a) => {
                a.ctx() != ast::ExprContext::Load
                    || matches!(a.attr().as_str(), "f_locals" | "currentframe" | "_getframe")
            }
            ast::ExprKind::Lambda(_) | ast::ExprKind::Generator(_) => ast::helpers::any_over_expr(
                e,
                |inner| matches!(inner.classify(), ast::ExprKind::Name(n) if n.id() == receiver),
            ),
            ast::ExprKind::Yield(_) | ast::ExprKind::YieldFrom(_) | ast::ExprKind::Await(_) => true,
            _ => false,
        })
}

/// Literal factories cannot observe partial fields, publish self or invoke another override.
pub(super) fn returns_literal(method: ast::StmtFunctionDef<'_>) -> bool {
    let Some((prefix, (ast::StmtKind::Return(ret),))) = method
        .body()
        .split_last_chunk()
        .map(|(tail, [node0])| (tail, (node0.classify(),)))
    else {
        return false;
    };
    prefix.iter().all(|stmt| {
        matches!(stmt.classify(), ast::StmtKind::Pass(_))
            || matches!(stmt.classify(), ast::StmtKind::Expr(expr) if matches!(&expr.value().classify(), ast::ExprKind::StringLiteral(_)))
    }) && ret.value().as_ref().is_some_and(|value| {
        !ast::helpers::any_over_expr(*value, |expr| {
            !expr.is_literal_expr() && !matches!(expr.classify(), ast::ExprKind::Dict(_) | ast::ExprKind::List(_) | ast::ExprKind::Tuple(_) | ast::ExprKind::Set(_))
        })
    })
}

/// Recognize a narrow publication point while retaining the actual loop,
/// its assertions, and all child stores for ordinary checking and lowering.
pub(super) fn publishes_to_children(
    statement: ast::Stmt<'_>,
    receiver: &str,
    ready: &HashSet<&str>,
) -> bool {
    let ast::StmtKind::For(loop_) = statement.classify() else {
        return false;
    };
    let Some(child) = loop_.target().as_name_expr() else {
        return false;
    };
    let Some((ast::StmtKind::Assign(store), checks)) = loop_
        .body()
        .split_last()
        .map(|(stmt, prefix)| (stmt.classify(), prefix))
    else {
        return false;
    };
    !loop_.is_async()
        && loop_.orelse().is_empty()
        && child.id() != receiver
        && receiver_field(loop_.iter(), receiver).is_some_and(|n| ready.contains(n))
        && checks
            .iter()
            .all(|stmt| matches!(stmt.classify(), ast::StmtKind::Assert(_)))
        && !ast::helpers::any_over_body(checks, |e| {
            matches!(e.classify(),
            ast::ExprKind::Name(n) if n.ctx() != ast::ExprContext::Load || n.id() == receiver)
        })
        && matches!(store.targets().as_array(), Some([target])
            if receiver_field(target, child.id()).is_some_and(|n| !n.starts_with("__")))
        && matches!(store.value().classify(), ast::ExprKind::Name(name) if name.id() == receiver)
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
    method: ast::StmtFunctionDef<'_>,
    kind: MethodKind,
    site: Site<'_>,
    binds: impl Fn(ast::Expr<'_>) -> bool,
) -> Result<Vec<String>, String> {
    let (ready, inherited) = match site {
        Site::Call(fields) => (fields, None),
        Site::Override(parent) => (&parent.initialized, Some(parent)),
    };
    let Some(parameter) = method.parameters().iter_non_variadic().next() else {
        return Err(module.error(&method, "an initializer hook requires a receiver"));
    };
    if kind != MethodKind::Instance
        || method.is_async()
        || imre_ast::code_flags::is_generator(method.body())
        || method.parameters().len() != 1
        || !method.decorator_list().is_empty()
    {
        return Err(module.error(
            &method,
            "an initializer hook must be an ordinary receiver-only method",
        ));
    }
    if returns_literal(method) {
        return Ok(Vec::new());
    }
    if inherited.is_some_and(|hook| hook.writes.is_empty()) {
        return Err(module.error(
            &method,
            "an initializer value hook must return a literal without observing self",
        ));
    }
    let receiver = parameter.name().as_str();
    let builtin_super = receiver != "super" && !module.bindings.contains_key("super");
    let mut initialized: HashSet<_> = ready.iter().map(String::as_str).collect();
    let mut fields = Vec::new();
    for stmt in method.body() {
        if matches!(stmt.classify(), ast::StmtKind::Pass(_))
            || matches!(stmt.classify(), ast::StmtKind::Expr(expr) if matches!(&expr.value().classify(), ast::ExprKind::StringLiteral(_)))
        {
            continue;
        }
        if builtin_super {
            if let Some(parent) = inherited
                && let ast::StmtKind::Expr(expr) = stmt.classify()
                && let ast::ExprKind::Call(call) = expr.value().classify()
                && call.arguments().is_empty()
                && super_method(call)
                    .is_some_and(|(attr, _)| attr.attr().as_str() == method.name().as_str())
            {
                fields.extend(parent.writes.iter().cloned());
                initialized.extend(parent.writes.iter().map(String::as_str));
                continue;
            }
            if ast::helpers::any_over_stmt(
                stmt,
                |expr| matches!(expr.classify(), ast::ExprKind::Call(call) if super_method(call).is_some()),
            ) {
                return Err(module.error(
                    &stmt,
                    "a field initializer cannot read or expose the incomplete instance",
                ));
            }
        }
        // A loop can execute zero times. Only local work is allowed
        // inside it, with the same receiver-read checks as in __init__.
        if matches!(
            stmt.classify(),
            ast::StmtKind::For(_) | ast::StmtKind::While(_)
        ) && initializer_loop(stmt, receiver, &initialized, |_| false)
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
                    &expr,
                    "a field initializer cannot read or expose the incomplete instance",
                ));
            }
            if ast::helpers::any_over_expr(value, |expr| {
                matches!(expr.classify(), ast::ExprKind::Name(n) if matches!(n.id(),
                    "vars" | "locals" | "eval" | "exec" | "super" | "__class__" | "breakpoint"))
            }) {
                return Err(module.error(
                    &value,
                    "a field initializer cannot inspect the unfinished frame",
                ));
            }
            let mut flat = Vec::new();
            for target in targets.iter() {
                if ast::helpers::any_over_expr(target, |expr| {
                    matches!(expr.classify(), ast::ExprKind::Starred(_))
                }) {
                    return Err(module.error(
                        &target,
                        "a field initializer requires fixed unpacking targets",
                    ));
                }
                initializer_targets(target, &mut flat);
            }
            for target in flat {
                match target.classify() {
                    ast::ExprKind::Name(local) if local.id() != receiver => {}
                    ast::ExprKind::Attribute(attr) if matches!(attr.value().classify(), ast::ExprKind::Name(n) if n.id() == receiver) =>
                    {
                        fields.push(attr.attr().to_string());
                        initialized.insert(attr.attr().as_str());
                    }
                    _ => {
                        return Err(module.error(
                            &target,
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
            let guarded_raise = matches!(stmt.classify(), ast::StmtKind::If(branch)
                if branch.elif_else_clauses().is_empty()
                    && matches!(branch.body().as_array().map(|nodes|nodes.map(|node|node.classify())), Some([ast::StmtKind::Raise(_)])));
            if guarded_raise
                || matches!(
                    stmt.classify(),
                    ast::StmtKind::Expr(_) | ast::StmtKind::Raise(_)
                )
            {
                let mut reads = SelfUse(receiver, None, &initialized);
                reads.visit_stmt(stmt);
                if let Some(expr) = reads.1 {
                    return Err(module.error(
                        &expr,
                        "a field initializer cannot expose the incomplete instance",
                    ));
                }
                if matches!(stmt.classify(), ast::StmtKind::Raise(_)) {
                    return Ok(parent.writes.clone());
                }
                continue;
            }
        }
        return Err(module.error(&stmt, "a field initializer must write fields directly"));
    }
    fields.sort_unstable();
    if fields.is_empty() || fields.windows(2).any(|p| p[0] == p[1]) {
        return Err(module.error(
            &method,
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
        methods[i].node(),
        kinds[i],
        site,
        |value| captures.binds(i, value),
    ))
}
