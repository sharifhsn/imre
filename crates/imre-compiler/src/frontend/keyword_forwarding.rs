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
    f: &mut Declaration<'_>,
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
    method: &mut Declaration<'_>,
    context: records::MethodContext,
    info: &ClassInfo,
) -> (Defaults, Option<DefinitionId>) {
    let classes = info.declarations;
    let types = info.types;
    if method.node().name().as_str() == "__init__"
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
    if method.node().name().as_str() == "__init__"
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
    if method.node().name().as_str() == "__init__"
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
    method: &mut Declaration<'_>,
    context: records::MethodContext,
    info: &ClassInfo,
) -> Option<Vec<Parameter>> {
    let classes = info.declarations;
    let params = &method.node().parameters();
    let pack = params.last_kwarg()?;
    if params.first_vararg().is_some()
        || params.any_positional_only()
        || !method.node().decorator_list().is_empty()
        || method.node().is_async()
        || method.node().type_params().is_some()
        || context.kind(classes) != crate::classes::MethodKind::Instance
        || !graph.modules[module].is_python_source()
        || graph.resolve_type(module, pack.annotation()?)
            != Some(Binding::Intrinsic(Intrinsic::Any))
    {
        return None;
    }
    let (index, call) = method
        .node()
        .body()
        .iter()
        .enumerate()
        .find_map(|(index, stmt)| {
            let ast::StmtKind::Expr(stmt) = stmt.classify() else {
                return None;
            };
            let call = stmt.value().as_call_expr()?;
            crate::classes::resolved_super_init(graph, module, call).then_some((index, call))
        })?;
    let (spread, written) = call.arguments().keywords().split_last()?;
    if calls::starred(call)
        || spread.arg().is_some()
        || spread.value().as_name_expr()?.id() != pack.name().as_str()
        || written.iter().any(|kw| kw.arg().is_none())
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
        || !source.node().decorator_list().is_empty()
        || source.node().is_async()
        || source.node().type_params().is_some()
        || source.node().parameters().last_kwarg().is_some()
        || source.node().parameters().first_vararg().is_some()
        || !source
            .node()
            .parameters()
            .iter_positionals()
            .take_while(|p| p.is_positional_only())
            .next()
            .is_none()
        || source
            .node()
            .parameters()
            .iter_positional_or_keyword()
            .count()
            <= call.arguments().args().len()
        || source.node().parameters().iter_non_variadic().count() != target.params.len()
        || !target
            .method
            .is_some_and(|ctx| ctx.index == init && ctx.class == base)
    {
        return None;
    }
    // New locals must be invisible outside the pack forwarding itself.
    // Do not introduce bindings across scopes, imports or reflective uses.
    fn closed(body: ast::Suite<'_>) -> bool {
        body.iter().all(|stmt| match stmt.classify() {
            ast::StmtKind::If(branch) => {
                closed(branch.body())
                    && branch
                        .elif_else_clauses()
                        .iter()
                        .all(|clause| closed(clause.body()))
            }
            ast::StmtKind::Expr(_)
            | ast::StmtKind::Assign(_)
            | ast::StmtKind::AnnAssign(_)
            | ast::StmtKind::Pass(_)
            | ast::StmtKind::Assert(_)
            | ast::StmtKind::Raise(_)
            | ast::StmtKind::Return(_) => true,
            _ => false,
        })
    }
    if !closed(method.node().body().slice(..index))
        || !closed(method.node().body().slice(index + 1..))
    {
        return None;
    }
    let mut uses = Uses {
        names: HashSet::new(),
        bound: HashSet::new(),
        keyword: pack.name().as_str(),
        reads: 0,
        safe: true,
    };
    for stmt in method.node().body() {
        uses.visit_stmt(stmt);
    }
    if !uses.safe || uses.bound.contains(uses.keyword) {
        return None;
    }
    let declared: HashSet<_> = params
        .iter_non_variadic()
        .map(|p| p.name().as_str())
        .collect();
    let mut options = Vec::new();
    for (i, (decl, formal)) in source
        .node()
        .parameters()
        .iter_non_variadic()
        .zip(&target.params)
        .enumerate()
    {
        let name = decl.name().as_str();
        if name != formal.name || ruff_python_stdlib::identifiers::is_mangled_private(name) {
            return None;
        }
        let keyword = written.iter().any(|kw| kw.arg().as_deref() == Some(name));
        if i <= call.arguments().args().len() || keyword {
            // Otherwise a **pack can duplicate this positional or named
            // input. Do not change the phase or priority of binding errors.
            if !declared.contains(name) || (i <= call.arguments().args().len() && keyword) {
                return None;
            }
            continue;
        }
        let default = decl.default()?;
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
                .any(|p| kw.arg().as_deref() == Some(p.name.as_str()))
        })
    {
        return None;
    }
    let range = spread.range();
    let mut edit = FunctionEdit::new(method.node());
    let prefix = if uses.reads > 1 {
        let inert = |expr: ast::Expr<'_>| {
            if calls::scalar_literal(expr, &graph.modules[module].source).is_ok() {
                return true;
            }
            let root = expr.as_attribute_expr().map_or(expr, |attr| attr.value());
            root.as_name_expr().is_some_and(|n| {
                let name = n.id();
                name != uses.keyword
                    && !declared.contains(name)
                    && !uses.bound.contains(name)
                    && enums::member_default(graph, module, classes, expr).is_some()
            })
        };
        observations::prefix(
            &mut edit.builder,
            method.node().body().slice(..index),
            &mut options,
            uses.keyword,
            uses.reads - 1,
            inert,
        )?
    } else {
        Vec::new()
    };
    *method = append_options(edit, index, range, &options, true, prefix);
    Some(options)
}

/// Replace a single **options at a resolved super call with the remaining
/// builtin keywords. The pack must never escape or shadow any source read.
fn expand_builtin_initializer(
    graph: &SourceGraph,
    module: ModuleId,
    method: &mut Declaration<'_>,
    params: impl IntoIterator<Item = Parameter>,
) -> Option<Vec<Parameter>> {
    let signature = &method.node().parameters();
    let pack = signature.last_kwarg()?;
    if signature.first_vararg().is_some()
        || signature.any_positional_only()
        || pack.annotation().is_some_and(|expr| {
            graph.resolve_type(module, expr) != Some(Binding::Intrinsic(Intrinsic::Any))
        })
    {
        return None;
    }
    let declared: HashSet<_> = signature
        .iter_non_variadic()
        .map(|p| p.name().as_str())
        .collect();
    let mut uses = Uses {
        names: HashSet::new(),
        bound: HashSet::new(),
        keyword: pack.name().as_str(),
        reads: 0,
        safe: true,
    };
    let mut site = None;
    for (index, stmt) in method.node().body().iter().enumerate() {
        if !matches!(
            stmt.classify(),
            ast::StmtKind::Assign(_)
                | ast::StmtKind::AnnAssign(_)
                | ast::StmtKind::Expr(_)
                | ast::StmtKind::Pass(_)
                | ast::StmtKind::Assert(_)
        ) {
            return None;
        }
        uses.visit_stmt(stmt);
        if let ast::StmtKind::Expr(stmt) = stmt.classify()
            && let Some(call) = stmt.value().as_call_expr()
            && crate::classes::resolved_super_init(graph, module, call)
            && !calls::starred(call)
            && let Some((kw, written)) = call.arguments().keywords().split_last()
            && written.iter().all(|k| k.arg().is_some())
            && kw.arg().is_none()
            && kw
                .value()
                .as_name_expr()
                .is_some_and(|n| n.id() == uses.keyword)
        {
            site = Some((index, call.arguments().args().len(), written, kw.range()));
        }
    }
    let (index, positional, written, range) = site?;
    if !uses.safe || uses.reads != 1 || uses.bound.contains(uses.keyword) {
        return None;
    }
    let mut options = Vec::new();
    for mut p in params.into_iter().skip(positional) {
        let name = p.name.as_str();
        if written.iter().any(|kw| kw.arg().as_deref() == Some(name)) || declared.contains(name) {
            continue;
        }
        if p.default.is_none() || name == uses.keyword || uses.names.contains(name) {
            return None;
        }
        p.kind = ParameterKind::KeywordOnly;
        options.push(p);
    }
    *method = append_options(
        FunctionEdit::new(method.node()),
        index,
        range,
        &options,
        false,
        Vec::new(),
    );
    Some(options)
}

/// Expand one final **mapping at the checked call site. Keep the
/// caller's evaluation order and the original argument source range.
fn forward_keywords<'a>(
    edit: &mut FunctionEdit<'_>,
    index: usize,
    range: TextRange,
    names: impl IntoIterator<Item = &'a str>,
    residual: bool,
    mut prefix: Vec<syntax::StmtId>,
) {
    let node = edit.source;
    let statement = node.body().at(index);
    let value = match statement.classify() {
        ast::StmtKind::Assign(s) => s.value(),
        ast::StmtKind::Expr(s) => s.value(),
        ast::StmtKind::Return(s) => s.value().unwrap(),
        _ => unreachable!(),
    };
    let call = value.as_call_expr().expect("checked forwarding call");
    let b = &mut edit.builder;
    let (spread, written) = call
        .arguments()
        .keywords()
        .split_last()
        .expect("checked trailing mapping");
    let mut keywords: Vec<_> = written.iter().map(|kw| b.copy_node(kw)).collect();
    for name in names {
        let arg = Some(syntax::ident(b, range, name));
        let value = syntax::load(b, range, name);
        keywords.push(b.add(ast::build::Keyword { range, arg, value }));
    }
    if residual {
        keywords.push(b.copy_node(spread));
    }
    let func = b.copy_node(call.func());
    let args: Vec<_> = call
        .arguments()
        .args()
        .iter()
        .map(|a| b.copy_node(a))
        .collect();
    let replacement = syntax::call(
        b,
        call.range(),
        func,
        call.arguments().range(),
        args,
        keywords,
    );
    if prefix.is_empty() {
        prefix.extend(node.body().slice(..index).iter().map(|s| b.copy_node(s)));
    }
    prefix.push(syntax::replace_in(b, statement, value, replacement.into()));
    prefix.extend(
        node.body()
            .slice(index + 1..)
            .iter()
            .map(|s| b.copy_node(s)),
    );
    edit.body = Some(b.list(prefix));
}

fn append_options(
    mut edit: FunctionEdit<'_>,
    index: usize,
    range: TextRange,
    options: &[Parameter],
    residual: bool,
    prefix: Vec<syntax::StmtId>,
) -> Declaration<'static> {
    let params = edit.source.parameters();
    let b = &mut edit.builder;
    let mut items: Vec<_> = params
        .items()
        .iter()
        .filter(|p| !p.is_kwarg())
        .map(|p| b.copy_node(p))
        .collect();
    for option in options {
        let name = syntax::ident(b, range, &option.name);
        items.push(b.add(ast::build::Parameter {
            range,
            kind: ast::ParameterKind::KeywordOnly,
            name,
            annotation: None,
            default: None,
        }));
    }
    if residual && let Some(kw) = params.last_kwarg() {
        items.push(b.copy_node(kw));
    }
    edit.signature(items);
    let names = options
        .iter()
        .filter(|p| p.kind != ParameterKind::ForwardedPresence)
        .map(|p| p.name.as_str());
    forward_keywords(&mut edit, index, range, names, residual, prefix);
    edit.finish()
}

fn expand_initializer(
    graph: &SourceGraph,
    module: ModuleId,
    method: &mut Declaration<'_>,
    context: records::MethodContext,
    classes: &Classes,
) -> Option<DefinitionId> {
    let parameters = &method.node().parameters();
    let positional = parameters.first_vararg()?;
    let keywords = parameters.last_kwarg()?;
    if positional.annotation().is_some()
        || keywords.annotation().is_some()
        || parameters.any_positional_only()
        || !parameters.iter_keyword_only().next().is_none()
        || parameters.iter_positional_or_keyword().count() != 1
    {
        return None;
    }
    let after_doc = usize::from(docstring_literal(method.node().body()).is_some());
    let (first, tail) = method.node().body().slice(after_doc..).split_first()?;
    let ast::StmtKind::Expr(stmt) = first.classify() else {
        return None;
    };
    let call = stmt.value().as_call_expr()?;
    let origin = classes.definitions[context.class].method_origins[context.index];
    let parent = &classes.definitions[classes.definitions[classes.ids[&origin]].storage_base?];
    let direct =
        crate::classes::direct_base_init(graph, module, parent.definition, method.node(), call);
    if !direct && !crate::classes::resolved_super_init(graph, module, call) {
        return None;
    }
    let Some([ast::ExprKind::Starred(star)]) = &call
        .arguments()
        .args()
        .slice(usize::from(direct)..)
        .as_array()
        .map(|nodes| nodes.map(|node| node.classify()))
    else {
        return None;
    };
    let Some([kw]) = &call.arguments().keywords().as_array() else {
        return None;
    };
    if star.value().as_name_expr()?.id() != positional.name().as_str()
        || kw.arg().is_some()
        || kw.value().as_name_expr()?.id() != keywords.name().as_str()
    {
        return None;
    }

    let index = parent.initializer?;
    let base = &parent.methods[index];
    let params = &base.node().parameters();
    let base_module = parent.method_origins[index].module;
    if params.first_vararg().is_some()
        || params.last_kwarg().is_some()
        || !params.iter_keyword_only().next().is_none()
        || params.any_positional_only()
        || params.iter_positional_or_keyword().next().is_none()
    {
        return None;
    }
    let mut uses = Uses {
        names: HashSet::new(),
        bound: HashSet::new(),
        keyword: keywords.name().as_str(),
        reads: 0,
        safe: true,
    };
    // A base parameter may have the same name as the original callable or module.
    uses.visit_expr(call.func());
    for stmt in tail {
        uses.visit_stmt(stmt);
    }
    if !uses.safe
        || uses.names.contains(positional.name().as_str())
        || uses.names.contains(keywords.name().as_str())
    {
        return None;
    }
    let receiver = parameters
        .iter_positional_or_keyword()
        .next()
        .expect("checked parameter position")
        .name();
    let fixed = imre_ast::positional_or_keyword(*params).slice(1..);
    // A newly materialized parameter must not shadow a free name or a receiver.
    // Limit inherited defaults to immutables lowered from their defining module.
    if fixed.iter().any(|p| {
        p.name() == receiver
            || ruff_python_stdlib::identifiers::is_mangled_private(p.name().as_str())
            || uses.names.contains(p.name().as_str())
            || !p.annotation().is_some_and(scalar_annotation)
            || p.default().is_some_and(|d| {
                calls::scalar_literal(d, &graph.modules[base_module].source).is_err()
            })
    }) {
        return None;
    }
    let range = call.range();
    let mut edit = FunctionEdit::new(method.node());
    let b = &mut edit.builder;
    let func = b.copy_node(call.func());
    let mut args: Vec<_> = call
        .arguments()
        .args()
        .slice(..usize::from(direct))
        .iter()
        .map(|a| b.copy_node(a))
        .collect();
    for p in fixed {
        args.push(syntax::load(b, range, p.name().as_str()));
    }
    let replacement = syntax::call(b, range, func, call.arguments().range(), args, []);
    let mut body: Vec<_> = edit
        .source
        .body()
        .slice(..after_doc)
        .iter()
        .map(|s| b.copy_node(s))
        .collect();
    body.push(syntax::replace_in(
        b,
        first,
        stmt.value(),
        replacement.into(),
    ));
    body.extend(tail.iter().map(|s| b.copy_node(s)));
    edit.body = Some(b.list(body));
    let items = b.copy_nodes(parameters.iter_positionals().chain(fixed));
    edit.parameters = Some(b.add(ast::build::Parameters {
        range: parameters.range(),
        items,
    }));
    *method = edit.finish();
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
    fn visit_expr(&mut self, expr: ast::Expr<'a>) {
        if let ast::ExprKind::Name(n) = expr.classify() {
            let name = n.id();
            self.names.insert(name);
            if n.ctx() != ast::ExprContext::Load {
                self.bound.insert(name);
            }
            self.reads += usize::from(name == self.keyword);
            self.safe &= !matches!(name, "locals" | "vars" | "exec" | "eval");
        }
        self.safe &= !matches!(
            expr.classify(),
            ast::ExprKind::Lambda(_)
                | ast::ExprKind::Named(_)
                | ast::ExprKind::ListComp(_)
                | ast::ExprKind::SetComp(_)
                | ast::ExprKind::DictComp(_)
                | ast::ExprKind::Generator(_)
        );
        walk_expr(self, expr.classify());
    }
}

/// The source of each forwarded default and the single pack use it replaces.
struct Forwarding<'a> {
    statement: usize,
    range: ruff_text_size::TextRange,
    origin: ModuleId,
    options: Vec<ast::Parameter<'a>>,
}

fn forwarding<'a>(
    graph: &'a SourceGraph,
    module: ModuleId,
    function: ast::StmtFunctionDef<'_>,
    classes: &'a Classes,
    constructor_only: bool,
) -> Option<Forwarding<'a>> {
    let parameters = &function.parameters();
    let keyword = parameters.last_kwarg()?;
    if function.is_async() || parameters.first_vararg().is_some() || keyword.annotation().is_some()
    {
        return None;
    }
    let bound: HashSet<_> = parameters
        .iter_non_variadic()
        .map(|p| p.name().as_str())
        .collect();
    let mut uses = Uses {
        names: bound.clone(),
        bound,
        keyword: keyword.name().as_str(),
        reads: 0,
        safe: true,
    };
    let mut site = None;
    for (index, stmt) in function.body().iter().enumerate() {
        let expr = match stmt.classify() {
            ast::StmtKind::Assign(s)
                if matches!(
                    s.targets()
                        .as_array()
                        .map(|nodes| nodes.map(|node| node.classify())),
                    Some([ast::ExprKind::Name(_)])
                ) =>
            {
                Some(s.value())
            }
            ast::StmtKind::Expr(s) => Some(s.value()),
            ast::StmtKind::Return(s) => s.value(),
            ast::StmtKind::Pass(_) => None,
            _ => return None,
        };
        uses.visit_stmt(stmt);
        if let Some(call) = expr.and_then(ast::Expr::as_call_expr)
            && let Some((kw, written)) = call.arguments().keywords().split_last()
            && written.iter().all(|kw| kw.arg().is_some())
            && kw.arg().is_none()
            && matches!(kw.value().classify(), ast::ExprKind::Name(n) if n.id() == keyword.name().as_str())
            && !calls::starred(call)
            && let ast::ExprKind::Name(name) = call.func().classify()
            && let Some(Binding::Definition(def)) = graph.resolve(module, call.func())
        {
            site = Some((index, def, name.id(), call, written, kw.range()));
        }
    }
    let (index, def, name, call, written, range) = site?;
    if uses.reads != 1 || !uses.safe || uses.bound.contains(name) {
        return None;
    }
    let (target, receiver, origin) = match graph.modules[def.module]
        .parsed
        .syntax()
        .body()
        .at(def.statement)
        .classify()
    {
        ast::StmtKind::FunctionDef(f) if !constructor_only && written.is_empty() => {
            (f, 0, def.module)
        }
        ast::StmtKind::ClassDef(_) if graph.modules[module].bundled && module == def.module => {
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
                class.methods[init].node(),
                1,
                class.method_origins[init].module,
            )
        }
        _ => return None,
    };
    let callee = target.parameters();
    let supplied = receiver + call.arguments().args().len();
    if !target.decorator_list().is_empty()
        || target.is_async()
        || target.type_params().is_some()
        || callee.first_vararg().is_some()
        || (receiver == 0 && supplied != callee.iter_positionals().count())
    {
        return None;
    }
    let positional = imre_ast::positional_or_keyword(callee);
    let skip = supplied.checked_sub(callee.iter_positionals().count() - positional.len())?;
    if skip > positional.len() {
        return None;
    }
    let remaining = positional.slice(skip..);
    let (options, origin) = if callee.last_kwarg().is_some() {
        // Another wrapper can forward to the same closed constructor, even
        // when the caller's module is checked before the implementation.
        if receiver != 0
            || !graph.modules[def.module].bundled
            || callee.iter_keyword_only().next().is_some()
        {
            return None;
        }
        let next = forwarding(graph, def.module, target, classes, true)?;
        (next.options, next.origin)
    } else {
        let remaining = remaining.iter().chain(callee.iter_keyword_only());
        let options = remaining
            .filter(|p| {
                !written
                    .iter()
                    .any(|kw| kw.arg().as_deref() == Some(p.name().as_str()))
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
                .default()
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
    function: &mut Declaration<'_>,
    classes: &Classes,
) -> Option<(usize, ModuleId)> {
    let Forwarding {
        statement: index,
        range,
        origin,
        options,
    } = forwarding(graph, module, function.node(), classes, false)?;
    let mut edit = FunctionEdit::new(function.node());
    let params = edit.source.parameters();
    let first = params.iter_non_variadic().count();
    let b = &mut edit.builder;
    let mut items: Vec<_> = params
        .items()
        .iter()
        .filter(|p| !p.is_kwarg())
        .map(|p| b.copy_node(p))
        .collect();
    for p in &options {
        let name = b.copy_node(p.name());
        let annotation = p.annotation().map(|e| b.copy_node(e));
        let default = p.default().map(|e| b.copy_node(e));
        items.push(b.add(ast::build::Parameter {
            range: p.range(),
            kind: ast::ParameterKind::KeywordOnly,
            name,
            annotation,
            default,
        }));
    }
    edit.signature(items);
    forward_keywords(
        &mut edit,
        index,
        range,
        options.iter().map(|p| p.name().as_str()),
        false,
        Vec::new(),
    );
    *function = edit.finish();
    Some((first, origin))
}

fn scalar_annotation(expr: ast::Expr<'_>) -> bool {
    match expr.classify() {
        ast::ExprKind::Name(n) => matches!(n.id(), "bool" | "int" | "float" | "str" | "bytes"),
        ast::ExprKind::NoneLiteral(_) => true,
        ast::ExprKind::BinOp(b) if b.op() == ast::Operator::BitOr => {
            scalar_annotation(b.left()) && scalar_annotation(b.right())
        }
        _ => false,
    }
}
