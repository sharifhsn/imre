//! Normalize nonescaping keyword forwarding onto a known callee's fixed signature.

use super::*;
use ruff_python_ast::visitor::{Visitor, walk_expr};

pub(super) struct Defaults {
    pub(super) module: ModuleId,
    pub(super) forwarded: Option<(usize, ModuleId)>,
}

impl Defaults {
    pub(super) fn local(module: ModuleId) -> Self {
        Self {
            module,
            forwarded: None,
        }
    }
}

/// Carry the callee's source along with any imported default expressions.
pub(super) fn prepare(
    graph: &SourceGraph,
    module: ModuleId,
    f: &mut Cow<'_, ast::StmtFunctionDef>,
    classes: &Classes,
    owner: Option<usize>,
) -> Defaults {
    Defaults {
        module,
        forwarded: expand(graph, module, f, classes, owner),
    }
}

/// In an otherwise unchanged initializer, bind packs at a statically known
/// base call only when the call is first and no other statement observes them.
pub(super) fn prepare_method(
    graph: &SourceGraph,
    module: ModuleId,
    method: &mut Cow<'_, ast::StmtFunctionDef>,
    context: records::MethodContext,
    classes: &Classes,
) -> (Defaults, Option<DefinitionId>) {
    if method.name.as_str() == "__init__"
        && let Some(origin) = expand_initializer(graph, module, method, context, classes)
    {
        (
            Defaults {
                module,
                forwarded: Some((1, origin.module)),
            },
            Some(origin),
        )
    } else {
        (
            prepare(graph, module, method, classes, Some(context.class)),
            None,
        )
    }
}

fn expand_initializer(
    graph: &SourceGraph,
    module: ModuleId,
    method: &mut Cow<'_, ast::StmtFunctionDef>,
    context: records::MethodContext,
    classes: &Classes,
) -> Option<DefinitionId> {
    let parameters = &method.parameters;
    let positional = parameters.vararg.as_ref()?;
    let keywords = parameters.kwarg.as_ref()?;
    if positional.annotation.is_some()
        || keywords.annotation.is_some()
        || !parameters.posonlyargs.is_empty()
        || !parameters.kwonlyargs.is_empty()
        || parameters.args.len() != 1
    {
        return None;
    }
    let after_doc = usize::from(docstring_literal(&method.body).is_some());
    let (first, tail) = method.body.get(after_doc..)?.split_first()?;
    let ast::Stmt::Expr(stmt) = first else {
        return None;
    };
    let call = stmt.value.as_call_expr()?;
    let origin = classes.definitions[context.class].method_origins[context.index];
    let parent = &classes.definitions[classes.definitions[classes.ids[&origin]].storage_base?];
    let direct = crate::classes::direct_base_init(graph, module, parent.definition, method, call);
    if !direct
        && (!crate::classes::super_init(call)
            || graph.modules[module].bindings.contains_key("super")
            || [
                parameters.args[0].name().as_str(),
                positional.name.as_str(),
                keywords.name.as_str(),
            ]
            .contains(&"super"))
    {
        return None;
    }
    let [ast::Expr::Starred(star)] = &call.arguments.args[usize::from(direct)..] else {
        return None;
    };
    let [kw] = &*call.arguments.keywords else {
        return None;
    };
    if star.value.as_name_expr()?.id.as_str() != positional.name.as_str()
        || kw.arg.is_some()
        || kw.value.as_name_expr()?.id.as_str() != keywords.name.as_str()
    {
        return None;
    }

    let index = parent.initializer?;
    let base = &parent.methods[index];
    let params = &base.parameters;
    let base_module = parent.method_origins[index].module;
    if params.vararg.is_some()
        || params.kwarg.is_some()
        || !params.kwonlyargs.is_empty()
        || !params.posonlyargs.is_empty()
        || params.args.is_empty()
    {
        return None;
    }
    let mut uses = Uses {
        names: HashSet::new(),
        bound: HashSet::new(),
        stored: HashSet::new(),
        keyword: keywords.name.as_str(),
        reads: 0,
        safe: true,
    };
    // A base parameter may have the same name as the original callable or module.
    uses.visit_expr(&call.func);
    for stmt in tail {
        uses.visit_stmt(stmt);
    }
    if !uses.safe
        || uses.names.contains(positional.name.as_str())
        || uses.names.contains(keywords.name.as_str())
        || uses.bound.contains("super")
    {
        return None;
    }
    let receiver = parameters.args[0].name();
    let fixed = &params.args[1..];
    // A newly materialized parameter must not shadow a free name or a receiver.
    // Limit inherited defaults to immutables lowered from their defining module.
    if fixed.iter().any(|p| {
        p.name() == receiver
            || ruff_python_stdlib::identifiers::is_mangled_private(p.name().as_str())
            || uses.names.contains(p.name().as_str())
            || !p.annotation().is_some_and(scalar_annotation)
            || p.default.as_deref().is_some_and(|d| {
                calls::scalar_literal(d, &graph.modules[base_module].source).is_err()
            })
    }) {
        return None;
    }
    let range = call.range();
    let mut forwarded: Vec<_> = call.arguments.args[..usize::from(direct)].to_vec();
    forwarded.extend(fixed.iter().map(|p| {
        ast::Expr::Name(ast::ExprName {
            range,
            node_index: ast::AtomicNodeIndex::NONE,
            id: p.name().as_str().into(),
            ctx: ast::ExprContext::Load,
        })
    }));
    let method = method.to_mut();
    let ast::Stmt::Expr(stmt) = &mut method.body[after_doc] else {
        unreachable!()
    };
    let ast::Expr::Call(call) = &mut *stmt.value else {
        unreachable!()
    };
    call.arguments.args = forwarded.into_iter().collect();
    call.arguments.keywords.clear();
    method.parameters.vararg = None;
    method.parameters.kwarg = None;
    method.parameters.args.extend(fixed.iter().cloned());
    Some(parent.method_origins[index])
}

struct Uses<'a> {
    names: HashSet<&'a str>,
    bound: HashSet<&'a str>,
    /// Names the body itself assigns, which excludes the parameters.
    stored: HashSet<&'a str>,
    keyword: &'a str,
    reads: usize,
    safe: bool,
}

impl<'a> Visitor<'a> for Uses<'a> {
    fn visit_expr(&mut self, expr: &'a ast::Expr) {
        if let ast::Expr::Name(n) = expr {
            let name = n.id.as_str();
            self.names.insert(name);
            if n.ctx != ast::ExprContext::Load {
                self.bound.insert(name);
                self.stored.insert(name);
            }
            self.reads += usize::from(name == self.keyword);
            self.safe &= !matches!(name, "locals" | "vars" | "exec" | "eval");
        }
        self.safe &= !matches!(
            expr,
            ast::Expr::Lambda(_)
                | ast::Expr::Named(_)
                | ast::Expr::ListComp(_)
                | ast::Expr::SetComp(_)
                | ast::Expr::DictComp(_)
                | ast::Expr::Generator(_)
        );
        walk_expr(self, expr);
    }
}

/// Calls in the function's own scope that unpack the keyword pack last.
struct Sites<'a> {
    keyword: &'a str,
    calls: Vec<&'a ast::ExprCall>,
}

impl<'a> Visitor<'a> for Sites<'a> {
    fn visit_stmt(&mut self, stmt: &'a ast::Stmt) {
        if !matches!(stmt, ast::Stmt::FunctionDef(_) | ast::Stmt::ClassDef(_)) {
            ruff_python_ast::visitor::walk_stmt(self, stmt);
        }
    }

    fn visit_expr(&mut self, expr: &'a ast::Expr) {
        if let ast::Expr::Call(call) = expr
            && let Some(last) = call.arguments.keywords.last()
            && last.arg.is_none()
            && matches!(&last.value, ast::Expr::Name(n) if n.id.as_str() == self.keyword)
        {
            self.calls.push(call);
        }
        if !expr.is_lambda_expr() {
            walk_expr(self, expr);
        }
    }
}

/// Replaces the pack at the one forwarding call with its named options.
struct Rewrite {
    call: ruff_text_size::TextRange,
    expanded: std::cell::RefCell<Option<Vec<ast::Keyword>>>,
}

impl ruff_python_ast::visitor::transformer::Transformer for Rewrite {
    fn visit_expr(&self, expr: &mut ast::Expr) {
        if let ast::Expr::Call(call) = expr
            && call.range() == self.call
            && let Some(expanded) = self.expanded.take()
        {
            call.arguments.keywords.pop();
            call.arguments.keywords.extend(expanded);
            return;
        }
        ruff_python_ast::visitor::transformer::walk_expr(self, expr);
    }
}

/// The source of each forwarded default and the single pack use it replaces.
struct Forwarding {
    /// The forwarding call, wherever it is nested in the function's own scope.
    call: ruff_text_size::TextRange,
    range: ruff_text_size::TextRange,
    origin: ModuleId,
    options: Vec<ast::ParameterWithDefault>,
    /// Leading `pack.setdefault("name", literal)` statements, folded into defaults.
    folded: Vec<ruff_text_size::TextRange>,
}

/// `**kwargs: Unpack[SomeTypedDict]` names the same options as the forwarded callee.
fn unpacked(annotation: &ast::Expr) -> bool {
    let ast::Expr::Subscript(subscript) = annotation else {
        return false;
    };
    match &*subscript.value {
        ast::Expr::Name(name) => name.id.as_str() == "Unpack",
        ast::Expr::Attribute(attribute) => attribute.attr.as_str() == "Unpack",
        _ => false,
    }
}

/// An unconditional `pack.setdefault("name", True | False | None)` statement.
fn folded_default<'a>(stmt: &'a ast::Stmt, pack: &str) -> Option<(&'a str, &'a ast::Expr)> {
    let ast::Stmt::Expr(stmt) = stmt else {
        return None;
    };
    let call = stmt.value.as_call_expr()?;
    let method = call.func.as_attribute_expr()?;
    if method.attr.as_str() != "setdefault"
        || method.value.as_name_expr()?.id.as_str() != pack
        || !call.arguments.keywords.is_empty()
    {
        return None;
    }
    let [ast::Expr::StringLiteral(name), value] = &*call.arguments.args else {
        return None;
    };
    matches!(value, ast::Expr::BooleanLiteral(_) | ast::Expr::NoneLiteral(_))
        .then(|| (name.value.to_str(), value))
}

/// The class a local receiver is constructed from, when it is bound exactly once
/// by `name = Class(...)` or `with Class(...) as name`.
fn constructed_class(
    graph: &SourceGraph,
    module: ModuleId,
    function: &ast::StmtFunctionDef,
    receiver: &str,
    classes: &Classes,
) -> Option<usize> {
    struct Bindings<'a> {
        receiver: &'a str,
        stores: usize,
        constructor: Option<&'a ast::ExprCall>,
    }
    impl<'a> Bindings<'a> {
        fn bind(&mut self, target: &'a ast::Expr, value: &'a ast::Expr) {
            if matches!(target, ast::Expr::Name(name) if name.id.as_str() == self.receiver) {
                self.constructor = value.as_call_expr();
            }
        }
    }
    impl<'a> Visitor<'a> for Bindings<'a> {
        fn visit_stmt(&mut self, stmt: &'a ast::Stmt) {
            match stmt {
                ast::Stmt::FunctionDef(_) | ast::Stmt::ClassDef(_) => return,
                ast::Stmt::Assign(assign) => {
                    if let [target] = assign.targets.as_slice() {
                        self.bind(target, &assign.value);
                    }
                }
                ast::Stmt::With(with) => {
                    for item in &with.items {
                        if let Some(target) = &item.optional_vars {
                            self.bind(target, &item.context_expr);
                        }
                    }
                }
                _ => {}
            }
            ruff_python_ast::visitor::walk_stmt(self, stmt);
        }

        fn visit_expr(&mut self, expr: &'a ast::Expr) {
            if let ast::Expr::Name(name) = expr
                && name.id.as_str() == self.receiver
                && name.ctx != ast::ExprContext::Load
            {
                self.stores += 1;
            }
            walk_expr(self, expr);
        }
    }
    let mut bindings = Bindings {
        receiver,
        stores: 0,
        constructor: None,
    };
    bindings.visit_body(&function.body);
    if bindings.stores != 1 {
        return None;
    }
    let Some(Binding::Definition(def)) = graph.resolve(module, &bindings.constructor?.func) else {
        return None;
    };
    classes.ids.get(&def).copied()
}

fn forwarding(
    graph: &SourceGraph,
    module: ModuleId,
    function: &ast::StmtFunctionDef,
    classes: &Classes,
    owner: Option<usize>,
    depth: usize,
) -> Option<Forwarding> {
    let parameters = &function.parameters;
    let keyword = parameters.kwarg.as_ref()?;
    if function.is_async
        || parameters.vararg.is_some()
        || keyword.annotation.as_deref().is_some_and(|a| !unpacked(a))
        || depth > 8
    {
        return None;
    }
    let bound: HashSet<_> = parameters
        .iter_non_variadic_params()
        .map(|p| p.name().as_str())
        .collect();
    let mut uses = Uses {
        names: bound.clone(),
        bound,
        stored: HashSet::new(),
        keyword: keyword.name.as_str(),
        reads: 0,
        safe: true,
    };
    for stmt in &function.body {
        uses.visit_stmt(stmt);
    }
    // The pack's only use is one call that unpacks it last, anywhere in this scope.
    let mut sites = Sites {
        keyword: keyword.name.as_str(),
        calls: Vec::new(),
    };
    sites.visit_body(&function.body);
    let [call] = sites.calls.as_slice() else {
        return None;
    };
    let (kw, written) = call.arguments.keywords.split_last()?;
    if !written.iter().all(|kw| kw.arg.is_some()) || calls::starred(call) {
        return None;
    }
    // Before that call, the pack may only gain constant defaults for absent names.
    let after_doc = usize::from(docstring_literal(&function.body).is_some());
    let overrides: Vec<_> = function.body[after_doc..]
        .iter()
        .map_while(|stmt| Some((folded_default(stmt, uses.keyword)?, stmt.range())))
        .collect();
    if uses.reads != 1 + overrides.len() || !uses.safe {
        return None;
    }
    let range = kw.range;
    let (target, receiver, origin, target_owner) = match &*call.func {
        ast::Expr::Name(name) => {
            if uses.bound.contains(name.id.as_str()) {
                return None;
            }
            let Some(Binding::Definition(def)) = graph.resolve(module, &call.func) else {
                return None;
            };
            match &graph.modules[def.module].parsed.syntax().body[def.statement] {
                ast::Stmt::FunctionDef(f) => (f, 0, def.module, None),
                ast::Stmt::ClassDef(_)
                    if graph.modules[module].bundled && module == def.module =>
                {
                    let class = &classes.definitions[*classes.ids.get(&def)?];
                    // Only an ordinary class call uses the initializer's keyword contract.
                    if class.abc
                        || class.enum_members.is_some()
                        || class.methods.iter().any(|m| m.name.as_str() == "__new__")
                    {
                        return None;
                    }
                    let init = class.initializer?;
                    (
                        &*class.methods[init],
                        1,
                        class.method_origins[init].module,
                        classes.ids.get(&class.method_origins[init]).copied(),
                    )
                }
                _ => return None,
            }
        }
        // A method of the receiver's own class, or of a class constructed in this scope.
        ast::Expr::Attribute(attribute) => {
            let receiver = attribute.value.as_name_expr()?.id.as_str();
            let own = parameters
                .iter_non_variadic_params()
                .next()
                .is_some_and(|first| first.name().as_str() == receiver);
            let class_id = match owner {
                Some(class) if own && !uses.stored.contains(receiver) => class,
                _ => constructed_class(graph, module, function, receiver, classes)?,
            };
            let class = &classes.definitions[class_id];
            let name = attribute.attr.as_str();
            let mut matches = class
                .methods
                .iter()
                .enumerate()
                .filter(|(_, method)| method.name.as_str() == name);
            let (index, method) = matches.next()?;
            if matches.next().is_some()
                || class.method_kinds[index] != crate::classes::MethodKind::Instance
                || class.fields.iter().any(|field| field.name == name)
            {
                return None;
            }
            // The copied defaults belong to this implementation; an override may differ.
            let declared = class.method_origins[index];
            if classes.definitions.iter().enumerate().any(|(other, class)| {
                other != class_id
                    && class.bases.contains(&class_id)
                    && class.methods.iter().enumerate().any(|(i, method)| {
                        method.name.as_str() == name && class.method_origins[i] != declared
                    })
            }) {
                return None;
            }
            (
                &**method,
                1,
                declared.module,
                classes.ids.get(&declared).copied(),
            )
        }
        _ => return None,
    };
    let callee = &target.parameters;
    let supplied = receiver + call.arguments.args.len();
    if !target.decorator_list.is_empty()
        || target.is_async
        || target.type_params.is_some()
        || callee.vararg.is_some()
    {
        return None;
    }
    let unwritten = |p: &&ast::ParameterWithDefault| {
        !written
            .iter()
            .any(|kw| kw.arg.as_deref() == Some(p.name().as_str()))
    };
    let remaining = callee
        .args
        .get(supplied.checked_sub(callee.posonlyargs.len())?..)?
        .iter()
        .chain(&callee.kwonlyargs)
        .filter(unwritten);
    let (mut options, origin): (Vec<_>, _) = if callee.kwarg.is_some() {
        // The callee forwards its own pack in turn; its named parameters must
        // all be bound here, so every option comes from one final signature.
        if remaining.count() != 0 {
            return None;
        }
        let next = forwarding(graph, origin, target, classes, target_owner, depth + 1)?;
        let options = next.options.into_iter().filter(|p| unwritten(&p)).collect();
        (options, next.origin)
    } else {
        (remaining.cloned().collect(), origin)
    };
    for ((name, value), _) in &overrides {
        let option = options.iter_mut().find(|p| p.name().as_str() == *name)?;
        option.default = Some(Box::new((*value).clone()));
    }
    for option in &options {
        let name = option.name().as_str();
        if name == uses.keyword
            || uses.names.contains(name)
            || !option
                .default
                .as_deref()
                .is_some_and(|e| calls::scalar_literal(e, &graph.modules[origin].source).is_ok())
        {
            return None;
        }
    }
    Some(Forwarding {
        call: call.range(),
        range,
        origin,
        options,
        folded: overrides.into_iter().map(|(_, range)| range).collect(),
    })
}

fn expand(
    graph: &SourceGraph,
    module: ModuleId,
    function: &mut Cow<'_, ast::StmtFunctionDef>,
    classes: &Classes,
    owner: Option<usize>,
) -> Option<(usize, ModuleId)> {
    let Forwarding {
        call,
        range,
        origin,
        options,
        folded,
    } = forwarding(graph, module, function, classes, owner, 0)?;
    let expanded: Vec<_> = options
        .iter()
        .map(|p| {
            let name = p.name().as_str();
            ast::Keyword {
                range,
                node_index: ast::AtomicNodeIndex::NONE,
                arg: Some(ast::Identifier::new(name, range)),
                value: ast::Expr::Name(ast::ExprName {
                    range,
                    node_index: ast::AtomicNodeIndex::NONE,
                    id: name.into(),
                    ctx: ast::ExprContext::Load,
                }),
            }
        })
        .collect();
    let first = function.parameters.iter_non_variadic_params().count();
    let function = function.to_mut();
    function.parameters.kwarg = None;
    function.parameters.kwonlyargs.extend(options);
    function.body.retain(|stmt| !folded.contains(&stmt.range()));
    use ruff_python_ast::visitor::transformer::Transformer as _;
    let rewrite = Rewrite {
        call,
        expanded: std::cell::RefCell::new(Some(expanded)),
    };
    for stmt in &mut function.body {
        rewrite.visit_stmt(stmt);
    }
    debug_assert!(rewrite.expanded.borrow().is_none());
    Some((first, origin))
}

fn scalar_annotation(expr: &ast::Expr) -> bool {
    match expr {
        ast::Expr::Name(n) => matches!(n.id.as_str(), "bool" | "int" | "float" | "str" | "bytes"),
        ast::Expr::NoneLiteral(_) => true,
        ast::Expr::BinOp(b) if b.op == ast::Operator::BitOr => {
            scalar_annotation(&b.left) && scalar_annotation(&b.right)
        }
        _ => false,
    }
}
