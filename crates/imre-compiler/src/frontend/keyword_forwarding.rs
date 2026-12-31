//! Normalize nonescaping keyword forwarding onto a known callee's fixed signature.

pub(super) mod callbacks;
mod observations;

use super::*;
use ruff_python_ast::visitor::{Visitor, walk_expr};

pub(super) struct Defaults {
    pub(super) module: ModuleId,
    pub(super) forwarded: Option<(usize, ModuleId)>,
    /// Synthetic keyword-only parameters copied from a resolved signature.
    pub(super) native: Vec<Parameter>,
}

impl Defaults {
    pub(super) fn local(module: ModuleId) -> Self {
        Self {
            module,
            forwarded: None,
            native: Vec::new(),
        }
    }
}

/// Carry the callee's source along with any imported default expressions.
pub(super) fn prepare(
    graph: &SourceGraph,
    module: ModuleId,
    f: &mut Cow<'_, ast::StmtFunctionDef>,
    classes: &Classes,
) -> Defaults {
    Defaults {
        module,
        forwarded: expand(graph, module, f, classes),
        native: Vec::new(),
    }
}

/// Bind nonescaping packs at a statically known base call. Only the
/// resolved source initializer path admits prior read-only observations.
pub(super) fn prepare_method(
    graph: &SourceGraph,
    module: ModuleId,
    method: &mut Cow<'_, ast::StmtFunctionDef>,
    context: records::MethodContext,
    info: &ClassInfo,
) -> (Defaults, Option<DefinitionId>) {
    let classes = info.declarations;
    let types = info.types;
    if method.name.as_str() == "__init__"
        && let Some(native) = source_options(graph, module, method, context, info)
    {
        return (
            Defaults {
                native,
                ..Defaults::local(module)
            },
            None,
        );
    }
    if method.name.as_str() == "__init__"
        && classes.definitions[context.class].text_wrapper()
        && let Some(native) =
            expand_builtin_initializer(graph, module, method, text_wrapper::parameters(types))
    {
        return (
            Defaults {
                native,
                ..Defaults::local(module)
            },
            None,
        );
    }
    if method.name.as_str() == "__init__"
        && let Some(origin) = expand_initializer(graph, module, method, context, classes)
    {
        (
            Defaults {
                module,
                forwarded: Some((1, origin.module)),
                native: Vec::new(),
            },
            Some(origin),
        )
    } else {
        (prepare(graph, module, method, classes), None)
    }
}

/// In a direct base call, nonescaping **options can be split
/// into typed keyword-only inputs and a residual dictionary. Keep the
/// latter on both sides of the call. The actual base binder still owns
/// unknown-key errors, and every explicit value is evaluated in place.
fn source_options(
    graph: &SourceGraph,
    module: ModuleId,
    method: &mut Cow<'_, ast::StmtFunctionDef>,
    context: records::MethodContext,
    info: &ClassInfo,
) -> Option<Vec<Parameter>> {
    let classes = info.declarations;
    let params = &method.parameters;
    let pack = params.kwarg.as_deref()?;
    if params.vararg.is_some()
        || !params.posonlyargs.is_empty()
        || !method.decorator_list.is_empty()
        || method.is_async
        || method.type_params.is_some()
        || context.kind(classes) != crate::classes::MethodKind::Instance
        || !graph.modules[module].is_python_source()
        || graph.resolve_type(module, pack.annotation()?)
            != Some(Binding::Intrinsic(Intrinsic::Any))
    {
        return None;
    }
    let (index, call) = method.body.iter().enumerate().find_map(|(index, stmt)| {
        let ast::Stmt::Expr(stmt) = stmt else {
            return None;
        };
        let call = stmt.value.as_call_expr()?;
        crate::classes::resolved_super_init(graph, module, call).then_some((index, call))
    })?;
    let (spread, written) = call.arguments.keywords.split_last()?;
    if calls::starred(call)
        || spread.arg.is_some()
        || spread.value.as_name_expr()?.id.as_str() != pack.name.as_str()
        || written.iter().any(|kw| kw.arg.is_none())
    {
        return None;
    }
    let origin = classes.definitions[context.class].method_origins[context.index];
    let base = classes.definitions[classes.ids[&origin]].storage_base?;
    let parent = &classes.definitions[base];
    let init = parent.initializer?;
    let source = &parent.methods[init];
    let owner = parent.method_origins[init].module;
    let target = info.methods[base].get("__init__")?;
    if !graph.modules[owner].is_python_source()
        || parent.generated_initializer
        || parent.dataclass.is_some()
        || parent.enum_members.is_some()
        || parent.forwarder.is_some()
        || parent.allocation_guard.is_some()
        || classes.exceptions.contains_key(&parent.definition)
        || !source.decorator_list.is_empty()
        || source.is_async
        || source.type_params.is_some()
        || source.parameters.kwarg.is_some()
        || source.parameters.vararg.is_some()
        || !source.parameters.posonlyargs.is_empty()
        || source.parameters.args.len() <= call.arguments.args.len()
        || source.parameters.iter_non_variadic_params().count() != target.params.len()
        || !target
            .method
            .is_some_and(|ctx| ctx.index == init && ctx.class == base)
    {
        return None;
    }
    // New locals must be invisible outside the pack forwarding itself.
    // Do not introduce bindings across scopes, imports or reflective uses.
    fn closed(body: &[ast::Stmt]) -> bool {
        body.iter().all(|stmt| match stmt {
            ast::Stmt::If(branch) => {
                closed(&branch.body)
                    && branch
                        .elif_else_clauses
                        .iter()
                        .all(|clause| closed(&clause.body))
            }
            ast::Stmt::Expr(_)
            | ast::Stmt::Assign(_)
            | ast::Stmt::AnnAssign(_)
            | ast::Stmt::Pass(_)
            | ast::Stmt::Assert(_)
            | ast::Stmt::Raise(_)
            | ast::Stmt::Return(_) => true,
            _ => false,
        })
    }
    if !closed(&method.body[..index]) || !closed(&method.body[index + 1..]) {
        return None;
    }
    let mut uses = Uses {
        names: HashSet::new(),
        bound: HashSet::new(),
        keyword: pack.name.as_str(),
        reads: 0,
        safe: true,
    };
    for stmt in &method.body {
        uses.visit_stmt(stmt);
    }
    if !uses.safe || uses.bound.contains(uses.keyword) {
        return None;
    }
    let declared: HashSet<_> = params
        .iter_non_variadic_params()
        .map(|p| p.name().as_str())
        .collect();
    let mut options = Vec::new();
    for (i, (decl, formal)) in source
        .parameters
        .iter_non_variadic_params()
        .zip(&target.params)
        .enumerate()
    {
        let name = decl.name().as_str();
        if name != formal.name || ruff_python_stdlib::identifiers::is_mangled_private(name) {
            return None;
        }
        let keyword = written.iter().any(|kw| kw.arg.as_deref() == Some(name));
        if i <= call.arguments.args.len() || keyword {
            // Otherwise a **pack can duplicate this positional or named
            // input. Do not change the phase or priority of binding errors.
            if !declared.contains(name) || (i <= call.arguments.args.len() && keyword) {
                return None;
            }
            continue;
        }
        let default = decl.default.as_deref()?;
        if declared.contains(name)
            || uses.names.contains(name)
            || formal.default.is_none()
            || formal.ty == Type::Unrepresented
            || (calls::scalar_literal(default, &graph.modules[owner].source).is_err()
                && enums::member_default(graph, owner, classes, default).is_none())
        {
            return None;
        }
        let mut option = formal.clone();
        option.kind = ParameterKind::KeywordOnly;
        options.push(option);
    }
    if options.is_empty()
        || written.iter().any(|kw| {
            !target
                .params
                .iter()
                .any(|p| kw.arg.as_deref() == Some(p.name.as_str()))
        })
    {
        return None;
    }
    let range = spread.range;
    if uses.reads > 1 {
        let inert = |expr: &ast::Expr| {
            if calls::scalar_literal(expr, &graph.modules[module].source).is_ok() {
                return true;
            }
            let root = expr
                .as_attribute_expr()
                .map_or(expr, |attr| attr.value.as_ref());
            root.as_name_expr().is_some_and(|n| {
                let name = n.id.as_str();
                name != uses.keyword
                    && !declared.contains(name)
                    && !uses.bound.contains(name)
                    && enums::member_default(graph, module, classes, expr).is_some()
            })
        };
        let prefix = observations::prefix(
            &method.body[..index],
            &mut options,
            uses.keyword,
            uses.reads - 1,
            inert,
        )?;
        method.to_mut().body[..index].clone_from_slice(&prefix);
    }
    append_options(method, index, range, &options, true);
    Some(options)
}

/// Replace a single **options at a resolved super call with the remaining
/// builtin keywords. The pack must never escape or shadow any source read.
fn expand_builtin_initializer(
    graph: &SourceGraph,
    module: ModuleId,
    method: &mut Cow<'_, ast::StmtFunctionDef>,
    params: impl IntoIterator<Item = Parameter>,
) -> Option<Vec<Parameter>> {
    let signature = &method.parameters;
    let pack = signature.kwarg.as_deref()?;
    if signature.vararg.is_some()
        || !signature.posonlyargs.is_empty()
        || pack.annotation().is_some_and(|expr| {
            graph.resolve_type(module, expr) != Some(Binding::Intrinsic(Intrinsic::Any))
        })
    {
        return None;
    }
    let declared: HashSet<_> = signature
        .iter_non_variadic_params()
        .map(|p| p.name().as_str())
        .collect();
    let mut uses = Uses {
        names: HashSet::new(),
        bound: HashSet::new(),
        keyword: pack.name.as_str(),
        reads: 0,
        safe: true,
    };
    let mut site = None;
    for (index, stmt) in method.body.iter().enumerate() {
        if !matches!(
            stmt,
            ast::Stmt::Assign(_)
                | ast::Stmt::AnnAssign(_)
                | ast::Stmt::Expr(_)
                | ast::Stmt::Pass(_)
                | ast::Stmt::Assert(_)
        ) {
            return None;
        }
        uses.visit_stmt(stmt);
        if let ast::Stmt::Expr(stmt) = stmt
            && let Some(call) = stmt.value.as_call_expr()
            && crate::classes::resolved_super_init(graph, module, call)
            && !calls::starred(call)
            && let Some((kw, written)) = call.arguments.keywords.split_last()
            && written.iter().all(|k| k.arg.is_some())
            && kw.arg.is_none()
            && kw
                .value
                .as_name_expr()
                .is_some_and(|n| n.id == uses.keyword)
        {
            site = Some((index, call.arguments.args.len(), written, kw.range));
        }
    }
    let (index, positional, written, range) = site?;
    if !uses.safe || uses.reads != 1 || uses.bound.contains(uses.keyword) {
        return None;
    }
    let mut options = Vec::new();
    for mut p in params.into_iter().skip(positional) {
        let name = p.name.as_str();
        if written.iter().any(|kw| kw.arg.as_deref() == Some(name)) || declared.contains(name) {
            continue;
        }
        if p.default.is_none() || name == uses.keyword || uses.names.contains(name) {
            return None;
        }
        p.kind = ParameterKind::KeywordOnly;
        options.push(p);
    }
    append_options(method, index, range, &options, false);
    Some(options)
}

fn append_options(
    method: &mut Cow<'_, ast::StmtFunctionDef>,
    index: usize,
    range: TextRange,
    options: &[Parameter],
    residual: bool,
) {
    let method = method.to_mut();
    if !residual {
        method.parameters.kwarg = None;
    }
    let ast::Stmt::Expr(stmt) = &mut method.body[index] else {
        unreachable!()
    };
    let ast::Expr::Call(call) = &mut *stmt.value else {
        unreachable!()
    };
    let spread = call
        .arguments
        .keywords
        .pop()
        .expect("checked trailing mapping");
    for option in options {
        let name = option.name.as_str();
        method
            .parameters
            .kwonlyargs
            .push(ast::ParameterWithDefault {
                range,
                node_index: ast::AtomicNodeIndex::NONE,
                parameter: ast::Parameter {
                    range,
                    node_index: ast::AtomicNodeIndex::NONE,
                    name: ast::Identifier::new(name, range),
                    annotation: None,
                },
                default: None,
            });
        if option.kind == ParameterKind::ForwardedPresence {
            continue;
        }
        call.arguments.keywords.push(ast::Keyword {
            range,
            node_index: ast::AtomicNodeIndex::NONE,
            arg: Some(ast::Identifier::new(name, range)),
            value: ast::Expr::Name(ast::ExprName {
                range,
                node_index: ast::AtomicNodeIndex::NONE,
                id: name.into(),
                ctx: ast::ExprContext::Load,
            }),
        });
    }
    if residual {
        call.arguments.keywords.push(spread);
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
    if !direct && !crate::classes::resolved_super_init(graph, module, call) {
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

/// The source of each forwarded default and the single pack use it replaces.
struct Forwarding<'a> {
    statement: usize,
    range: ruff_text_size::TextRange,
    origin: ModuleId,
    options: Vec<&'a ast::ParameterWithDefault>,
}

fn forwarding<'a>(
    graph: &'a SourceGraph,
    module: ModuleId,
    function: &ast::StmtFunctionDef,
    classes: &'a Classes,
    constructor_only: bool,
) -> Option<Forwarding<'a>> {
    let parameters = &function.parameters;
    let keyword = parameters.kwarg.as_ref()?;
    if function.is_async || parameters.vararg.is_some() || keyword.annotation.is_some() {
        return None;
    }
    let bound: HashSet<_> = parameters
        .iter_non_variadic_params()
        .map(|p| p.name().as_str())
        .collect();
    let mut uses = Uses {
        names: bound.clone(),
        bound,
        keyword: keyword.name.as_str(),
        reads: 0,
        safe: true,
    };
    let mut site = None;
    for (index, stmt) in function.body.iter().enumerate() {
        let expr = match stmt {
            ast::Stmt::Assign(s) if matches!(s.targets.as_slice(), [ast::Expr::Name(_)]) => {
                Some(&*s.value)
            }
            ast::Stmt::Expr(s) => Some(&*s.value),
            ast::Stmt::Return(s) => s.value.as_deref(),
            ast::Stmt::Pass(_) => None,
            _ => return None,
        };
        uses.visit_stmt(stmt);
        if let Some(ast::Expr::Call(call)) = expr
            && let Some((kw, written)) = call.arguments.keywords.split_last()
            && written.iter().all(|kw| kw.arg.is_some())
            && kw.arg.is_none()
            && matches!(&kw.value, ast::Expr::Name(n) if n.id.as_str() == keyword.name.as_str())
            && !calls::starred(call)
            && let ast::Expr::Name(name) = &*call.func
            && let Some(Binding::Definition(def)) = graph.resolve(module, &call.func)
        {
            site = Some((index, def, name.id.as_str(), call, written, kw.range));
        }
    }
    let (index, def, name, call, written, range) = site?;
    if uses.reads != 1 || !uses.safe || uses.bound.contains(name) {
        return None;
    }
    let (target, receiver, origin) = match &graph.modules[def.module].parsed.syntax().body
        [def.statement]
    {
        ast::Stmt::FunctionDef(f) if !constructor_only && written.is_empty() => (f, 0, def.module),
        ast::Stmt::ClassDef(_) if graph.modules[module].bundled && module == def.module => {
            let class = &classes.definitions[*classes.ids.get(&def)?];
            // Only an ordinary class call uses the initializer's keyword contract.
            if class.abc
                || class.enum_members.is_some()
                || class.methods.iter().any(|m| m.name.as_str() == "__new__")
            {
                return None;
            }
            let init = class.initializer?;
            (&*class.methods[init], 1, class.method_origins[init].module)
        }
        _ => return None,
    };
    let callee = &target.parameters;
    let supplied = receiver + call.arguments.args.len();
    if !target.decorator_list.is_empty()
        || target.is_async
        || target.type_params.is_some()
        || callee.vararg.is_some()
        || (receiver == 0 && supplied != callee.posonlyargs.len() + callee.args.len())
    {
        return None;
    }
    let remaining = callee
        .args
        .get(supplied.checked_sub(callee.posonlyargs.len())?..)?;
    let (options, origin) = if callee.kwarg.is_some() {
        // Another wrapper can forward to the same closed constructor, even
        // when the caller's module is checked before the implementation.
        if receiver != 0 || !graph.modules[def.module].bundled || !callee.kwonlyargs.is_empty() {
            return None;
        }
        let next = forwarding(graph, def.module, target, classes, true)?;
        (next.options, next.origin)
    } else {
        let remaining = remaining.iter().chain(&callee.kwonlyargs);
        let options = remaining
            .filter(|p| {
                !written
                    .iter()
                    .any(|kw| kw.arg.as_deref() == Some(p.name().as_str()))
            })
            .collect();
        (options, origin)
    };
    for option in &options {
        let name = option.name().as_str();
        if name == uses.keyword
            || uses.names.contains(name)
            || option.annotation().is_some_and(|a| !scalar_annotation(a))
            || !option
                .default
                .as_deref()
                .is_some_and(|e| calls::scalar_literal(e, &graph.modules[origin].source).is_ok())
        {
            return None;
        }
    }
    Some(Forwarding {
        statement: index,
        range,
        origin,
        options,
    })
}

fn expand(
    graph: &SourceGraph,
    module: ModuleId,
    function: &mut Cow<'_, ast::StmtFunctionDef>,
    classes: &Classes,
) -> Option<(usize, ModuleId)> {
    let Forwarding {
        statement: index,
        range,
        origin,
        options,
    } = forwarding(graph, module, function, classes, false)?;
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
    function
        .parameters
        .kwonlyargs
        .extend(options.into_iter().cloned());
    let value = match &mut function.body[index] {
        ast::Stmt::Assign(s) => &mut *s.value,
        ast::Stmt::Expr(s) => &mut *s.value,
        ast::Stmt::Return(s) => s.value.as_deref_mut().unwrap(),
        _ => unreachable!(),
    };
    let ast::Expr::Call(call) = value else {
        unreachable!()
    };
    call.arguments.keywords.pop();
    call.arguments.keywords.extend(expanded);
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
