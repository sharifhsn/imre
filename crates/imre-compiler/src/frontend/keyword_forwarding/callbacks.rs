//! Carry a callback in its own typed slot through a closed forwarding
//! function. No function pointer passes through an erased dictionary.

use super::*;
use ruff_python_ast::visitor::{walk_parameter, walk_stmt};

/// Only a direct child of the function that owns the fresh rest dictionary
/// can close over this split. The compiler-introduced name has no source
/// symbol. Track it by the exact lexical site and checked storage type.
pub(in crate::frontend) struct Pack {
    rest: (String, Type),
    callback: (String, Type),
}

impl Pack {
    pub(in crate::frontend) fn carries(&self, name: &str, ty: Type) -> bool {
        self.rest.0 == name && self.rest.1 == ty
    }

    pub(in crate::frontend) fn synthetic(&self, name: &str, ty: Type) -> bool {
        self.callback.0 == name && self.callback.1 == ty
    }
}

/// Resolve one lexical use of the rest dictionary, possibly in a closure.
/// The extra parameter must neither shadow an existing name nor itself
/// be shadowed at the call. SourceGraph separately verifies every caller.
struct Spread<'a, 'ast> {
    name: &'a str,
    call: Option<ast::ExprCall<'ast>>,
    reads: usize,
    names: HashSet<String>,
    bound: HashSet<String>,
}

impl<'ast> Visitor<'ast> for Spread<'_, 'ast> {
    fn visit_body(&mut self, body: ast::Suite<'ast>) {
        self.bound.extend(crate::narrowing::assigned_names(body));
        ruff_python_ast::visitor::walk_body(self, body);
    }

    fn visit_stmt(&mut self, stmt: ast::Stmt<'ast>) {
        match stmt.classify() {
            ast::StmtKind::FunctionDef(f) => {
                self.bound.insert(f.name().to_string());
            }
            // Source-only names and dynamic namespace observations make
            // the split unsafe even when a load is absent from the AST.
            ast::StmtKind::Import(_)
            | ast::StmtKind::ImportFrom(_)
            | ast::StmtKind::Global(_)
            | ast::StmtKind::Nonlocal(_)
            | ast::StmtKind::ClassDef(_)
            | ast::StmtKind::TypeAlias(_) => {
                self.bound.insert(self.name.to_owned());
            }
            _ => {}
        }
        walk_stmt(self, stmt.classify());
    }

    fn visit_parameter(&mut self, p: ast::Parameter<'ast>) {
        self.bound.insert(p.name().to_string());
        walk_parameter(self, p);
    }

    fn visit_expr(&mut self, expr: ast::Expr<'ast>) {
        if let ast::ExprKind::Name(n) = expr.classify() {
            self.reads += usize::from(n.id() == self.name);
            self.names.insert(n.id().to_string());
            if matches!(n.id(), "vars" | "locals" | "eval" | "exec" | "dir") {
                self.bound.insert(self.name.to_owned());
            }
            if n.ctx() != ast::ExprContext::Load {
                self.bound.insert(n.id().to_string());
            }
        }
        if let ast::ExprKind::Call(call) = expr.classify()
            && let Some([kw]) = call.arguments().keywords().as_array()
            && kw.arg().is_none()
            && matches!(kw.value().classify(),ast::ExprKind::Name(n) if n.id() == self.name)
        {
            self.call = Some(call);
        }
        walk_expr(self, expr.classify());
    }
}

fn split<'a>(
    info: &ClassInfo,
    module: ModuleId,
    f: ast::StmtFunctionDef<'a>,
    signature: &Signature,
) -> Option<(ast::ExprCall<'a>, Parameter)> {
    let entry = signature.keyword_entry.as_deref()?;
    let pack = f.parameters().last_kwarg()?;
    if info.types.mapping(signature.params.last()?.ty)?.1 != Type::ObjectValue {
        return None;
    }
    let mut use_ = Spread {
        name: pack.name().as_str(),
        call: None,
        reads: 0,
        names: HashSet::new(),
        bound: HashSet::new(),
    };
    use_.visit_body(f.body());
    let call = use_.call?;
    let ast::ExprKind::Name(callee) = call.func().classify() else {
        return None;
    };
    if use_.reads != 1 || use_.bound.contains(pack.name().as_str()) || calls::starred(call) {
        return None;
    }
    let class = if let Some(parameter) = signature.params.iter().find(|p| p.name == callee.id()) {
        // A typed class parameter can select only constructors whose fixed
        // signatures and defaults are checked by record_constructor_value.
        // Reject competing local bindings, including a child parameter.
        let mut competing = false;
        for (i, stmt) in f.body().iter().enumerate() {
            if let ast::StmtKind::If(guard) = stmt.classify()
                && let Some([ast::StmtKind::Assign(store)]) = guard
                    .body()
                    .as_array()
                    .map(|nodes| nodes.map(|node| node.classify()))
                && let Some([ast::ExprKind::Name(lhs)]) = store
                    .targets()
                    .as_array()
                    .map(|nodes| nodes.map(|node| node.classify()))
                && lhs.id() == callee.id()
                && guard.elif_else_clauses().is_empty()
            {
                continue;
            }
            let mut scope = Spread {
                name: callee.id(),
                call: None,
                reads: 0,
                names: HashSet::new(),
                bound: HashSet::new(),
            };
            scope.visit_body(f.body().slice(i..i + 1));
            competing |= scope.bound.contains(callee.id());
        }
        if competing {
            return None;
        }
        let ty = info.types.payload(parameter.ty).unwrap_or(parameter.ty);
        info.types.constructor_base(ty)?
    } else {
        if use_.bound.contains(callee.id()) {
            return None;
        }
        let Binding::Definition(owner) = info.graph.resolve(module, call.func())? else {
            return None;
        };
        *info.declarations.ids.get(&owner)?
    };
    let record = &info.declarations.definitions[class];
    if record.allocation_guard.is_some()
        || record.forwarder.is_some()
        || record.enum_members.is_some()
        || record.dataclass.is_some()
        || record.methods.iter().any(|m| m.name.as_str() == "__new__")
    {
        return None;
    }
    let init = info.methods[class].get("__init__")?;
    let mut candidates = init
        .params
        .iter()
        .skip(1 + call.arguments().args().len())
        .filter(|p| {
            matches!(
                p.kind,
                ParameterKind::KeywordOnly | ParameterKind::PositionalOrKeyword
            ) && p
                .default
                .as_ref()
                .is_some_and(|e| matches!(&e.kind, ExprKind::Absent(inner) if matches!(inner.kind, ExprKind::None)))
                && info
                    .types
                    .payload(p.ty)
                    .is_some_and(|ty| info.types.is_synchronous_callback(ty))
                && entry.contains(&p.name)
                && !use_.names.contains(&p.name)
                && !use_.bound.contains(&p.name)
                && !signature.params.iter().any(|other| other.name == p.name)
        });
    let mut option = candidates.next()?.clone();
    if candidates.next().is_some() {
        return None;
    }
    option.kind = ParameterKind::KeywordOnly;
    Some((call, option))
}

fn insert_keyword(
    b: &mut ast::Builder,
    call: ast::ExprCall<'_>,
    name: &str,
    range: TextRange,
    value: syntax::ExprId,
) -> syntax::ExprId {
    let arg = Some(syntax::ident(b, range, name));
    let keyword = b.add(ast::build::Keyword { range, arg, value });
    let func = b.copy_node(call.func());
    let args: Vec<_> = call
        .arguments()
        .args()
        .iter()
        .map(|a| b.copy_node(a))
        .collect();
    let keywords: Vec<_> = std::iter::once(keyword)
        .chain(call.arguments().keywords().iter().map(|kw| b.copy_node(kw)))
        .collect();
    syntax::call(
        b,
        call.range(),
        func,
        call.arguments().range(),
        args,
        keywords,
    )
    .into()
}

struct Forward<'a> {
    site: ast::ExprCall<'a>,
    name: &'a str,
}
impl ast::Rewriter for Forward<'_> {
    fn replace_expr(
        &mut self,
        b: &mut ast::Builder,
        expr: ast::Expr<'_>,
    ) -> Option<syntax::ExprId> {
        if !ast::AstNode::is_same_node(expr, self.site) {
            return None;
        }
        let range = self.site.arguments().keywords().at(0).range();
        let value = syntax::load(b, range, self.name);
        Some(insert_keyword(b, self.site, self.name, range, value))
    }
}

pub(in crate::frontend) fn prepare(
    info: &mut ClassInfo,
    inference: &inference::Inference,
    signatures: &mut HashMap<DefinitionId, Signature>,
    functions: &mut [(ModuleId, Declaration<'_>, Signature)],
    owners: &[DefinitionId],
) {
    let mut moved = HashMap::new();
    for ((module, node, sig), &owner) in functions.iter_mut().zip(owners) {
        if sig.method.is_some()
            || !node.node().decorator_list().is_empty()
            || sig.asynchronous
            || signatures.get(&owner).is_none_or(|s| s.id != sig.id)
        {
            continue;
        }
        let Some((site, parameter)) = split(info, *module, node.node(), sig) else {
            continue;
        };
        let insert = node.node().parameters().iter_non_variadic().count();
        if !inference.insert_fixed_keyword(sig.id, insert, parameter.ty) {
            continue;
        }
        let f = node.node();
        let range = site.arguments().keywords().at(0).range();
        let name = parameter.name.as_str();
        if let Some(site) = f.body().iter().find_map(|stmt| match stmt.classify() {
            ast::StmtKind::FunctionDef(inner)
                if inner.range().contains_range(range)
                    && inner.decorator_list().is_empty()
                    && !inner.is_async() =>
            {
                Some(inner.name().range())
            }
            _ => None,
        }) {
            let rest = sig
                .params
                .last()
                .expect("split verified the rest parameter");
            info.forwarded_packs.insert(
                (*module, site),
                Pack {
                    rest: (rest.name.clone(), rest.ty),
                    callback: (name.to_owned(), parameter.ty),
                },
            );
        }
        let mut edit = FunctionEdit::new(f);
        let params = f.parameters();
        let b = &mut edit.builder;
        let mut items: Vec<_> = params
            .items()
            .iter()
            .filter(|p| !p.is_kwarg())
            .map(|p| b.copy_node(p))
            .collect();
        let label = syntax::ident(b, range, name);
        items.push(b.add(ast::build::Parameter {
            range,
            kind: ast::ParameterKind::KeywordOnly,
            name: label,
            annotation: None,
            default: None,
        }));
        if let Some(kw) = params.last_kwarg() {
            items.push(b.copy_node(kw));
        }
        let mut pass = Forward { site, name };
        edit.body = Some(b.map_list(f.body(), |b, s| b.rewrite_node(s, &mut pass)));
        edit.signature(items);
        *node = edit.finish();
        let mut origins = sig.parameter_declarations.to_vec();
        // Installed definitions can have a sparse (even empty) origin table.
        if insert < origins.len() {
            origins.insert(insert, ParameterOrigin::Unspecified);
        }
        sig.parameter_declarations = origins.into();
        sig.plain_source_signature = false;
        let expected = info
            .types
            .payload(parameter.ty)
            .expect("split verified optional callback");
        moved.insert(owner, (name.to_owned(), expected));
        sig.params.insert(insert, parameter);
        signatures.insert(owner, sig.clone());
    }
    if moved.is_empty() {
        return;
    }
    for (module, node, sig) in functions {
        if let Some((kw, value, site, expected)) =
            default_function(info.graph, *module, node.node(), sig, &moved)
        {
            info.forwarded_callbacks.insert((*module, site), expected);
            // The only remaining use of the fresh mapping is the final
            // spread. The stable local function is already constructed.
            let f = node.node();
            let mut edit = FunctionEdit::new(f);
            let b = &mut edit.builder;
            let last = f.body().last().unwrap();
            let target = last.as_return_stmt().unwrap().value().unwrap();
            let call = target.as_call_expr().unwrap();
            let replacement = b.copy_node(value);
            let replacement = insert_keyword(b, call, &kw, value.range(), replacement);
            let mut body: Vec<_> = f
                .body()
                .slice(..f.body().len() - 2)
                .iter()
                .map(|s| b.copy_node(s))
                .collect();
            body.push(syntax::replace_in(b, last, target, replacement));
            edit.body = Some(b.list(body));
            *node = edit.finish();
        }
    }
}

/// Only an absent key with a fresh dictionary, distinct earlier defaults
/// and a single final spread can bypass setdefault. The local function
/// is used once and is not visible to any other expression.
fn default_function<'f>(
    graph: &SourceGraph,
    module: ModuleId,
    f: ast::StmtFunctionDef<'f>,
    sig: &Signature,
    moved: &HashMap<DefinitionId, (String, Type)>,
) -> Option<(String, ast::Expr<'f>, TextRange, Type)> {
    let entry = sig.keyword_entry.as_deref()?;
    let name = f.parameters().last_kwarg()?.name().as_str();
    let mut uses = Spread {
        name,
        call: None,
        reads: 0,
        names: HashSet::new(),
        bound: HashSet::new(),
    };
    uses.visit_body(f.body());
    if uses.bound.contains(name) {
        return None;
    }
    let Some((prefix, (ast::StmtKind::Expr(effect), ast::StmtKind::Return(exit)))) = f
        .body()
        .split_last_chunk()
        .map(|(tail, [node0, node1])| (tail, (node0.classify(), node1.classify())))
    else {
        return None;
    };
    let ast::ExprKind::Call(call) = (exit.value()?).classify() else {
        return None;
    };
    let ast::ExprKind::Name(target) = call.func().classify() else {
        return None;
    };
    let Binding::Definition(owner) = graph.resolve(module, call.func())? else {
        return None;
    };
    let (key, expected) = moved.get(&owner)?;
    let [spread] = call.arguments().keywords().as_array()?;
    let bound = crate::narrowing::assigned_names(f.body());
    if entry.contains(key)
        || bound.contains(target.id())
        || closed_calls::parameters(f.parameters()).any(|p| p.name().as_str()==target.id())
        || spread.arg().is_some()
        || !matches!(spread.value().classify(),ast::ExprKind::Name(n) if n.id()==name)
        || call.arguments().args().iter().any(|arg| !matches!(arg.classify(),ast::ExprKind::Name(n) if n.id()!=name)
            && !matches!(arg.classify(),ast::ExprKind::Starred(s) if matches!(&s.value().classify(),ast::ExprKind::Name(n) if n.id()!=name)))
    {return None;}
    fn default_pair<'a>(expr: ast::Expr<'a>, name: &str) -> Option<(String, ast::Expr<'a>)> {
        let ast::ExprKind::Call(c) = expr.classify() else {
            return None;
        };
        let Some((ast::ExprKind::StringLiteral(k), value)) = c
            .arguments()
            .args()
            .as_array()
            .map(|[node0, node1]| (node0.classify(), node1))
        else {
            return None;
        };
        if !c.arguments().keywords().is_empty()
            || value.is_starred_expr()
            || !matches!(c.func().classify(),ast::ExprKind::Attribute(a) if a.attr().as_str()=="setdefault" && matches!(&a.value().classify(),ast::ExprKind::Name(n) if n.id()==name))
        {
            return None;
        }
        Some((k.value().to_string(), value))
    }
    let (stored, value) = default_pair(effect.value(), name)?;
    let ast::ExprKind::Name(local) = value.classify() else {
        return None;
    };
    if &stored != key
        || local.id() == name
        || local.id() == target.id()
        || closed_calls::parameters(f.parameters()).any(|p| p.name().as_str() == local.id())
    {
        return None;
    }
    let mut defined = None;
    let reads = |e: ast::Expr<'_>| matches!(e.classify(), ast::ExprKind::Name(n) if n.id()==name || n.id()==local.id());
    if call
        .arguments()
        .args()
        .iter()
        .any(|a| ast::helpers::any_over_expr(a, reads))
    {
        return None;
    }
    for (i, statement) in prefix.iter().enumerate() {
        if let ast::StmtKind::Expr(s) = statement.classify()
            && let Some((other, v)) = default_pair(s.value(), name)
        {
            if other == stored || ast::helpers::any_over_expr(v, reads) {
                return None;
            }
            continue;
        }
        if ast::helpers::any_over_stmt(statement, reads) {
            return None;
        }
        if let ast::StmtKind::FunctionDef(inner) = statement.classify()
            && inner.name().as_str() == local.id()
        {
            if defined.is_some() || inner.is_async() || !inner.decorator_list().is_empty() {
                return None;
            }
            defined = Some(inner.name().range());
        } else if crate::narrowing::assigned_names(prefix.slice(i..i + 1)).contains(local.id()) {
            return None;
        }
    }
    Some((stored, value, defined?, *expected))
}

/// A bool annotation does not imply conversion at a Python call boundary.
/// For a single-use local callback, check a truth-only parameter at the
/// receiving object ABI instead. Its tests still occur inside the body,
/// in order, and under the original short-circuit and exception edges.
fn truth_only(body: ast::Suite<'_>, name: &str) -> bool {
    struct Uses<'a> {
        name: &'a str,
        allowed: HashSet<TextRange>,
        seen: bool,
        valid: bool,
    }
    impl Uses<'_> {
        fn test(&mut self, e: ast::Expr<'_>) {
            match e.classify() {
                ast::ExprKind::Name(n) if n.id() == self.name => {
                    self.allowed.insert(n.range());
                }
                ast::ExprKind::BoolOp(op) => {
                    for v in op.values() {
                        self.test(v);
                    }
                }
                ast::ExprKind::UnaryOp(op) if op.op() == ast::UnaryOp::Not => {
                    self.test(op.operand())
                }
                _ => {}
            }
        }
    }
    impl<'a> Visitor<'a> for Uses<'_> {
        fn visit_stmt(&mut self, stmt: ast::Stmt<'a>) {
            match stmt.classify() {
                ast::StmtKind::If(branch) => {
                    self.test(branch.test());
                    for part in branch.elif_else_clauses() {
                        if let Some(test) = &part.test() {
                            self.test(*test);
                        }
                    }
                }
                ast::StmtKind::While(w) => self.test(w.test()),
                ast::StmtKind::Assert(a) => self.test(a.test()),
                ast::StmtKind::FunctionDef(_) | ast::StmtKind::ClassDef(_) => self.valid = false,
                _ => {}
            }
            walk_stmt(self, stmt.classify());
        }
        fn visit_expr(&mut self, e: ast::Expr<'a>) {
            if let ast::ExprKind::Name(n) = e.classify()
                && n.id() == self.name
            {
                self.seen = true;
                self.valid &=
                    n.ctx() == ast::ExprContext::Load && self.allowed.contains(&n.range());
            }
            walk_expr(self, e.classify());
        }
    }
    let mut uses = Uses {
        name,
        allowed: HashSet::new(),
        seen: false,
        valid: true,
    };
    uses.visit_body(body);
    uses.valid && uses.seen && !crate::narrowing::assigned_names(body).contains(name)
}

/// Return whether the checked None exits need wrapping. Validate all
/// parameters before mutating the signature. Declaration evidence for
/// the narrower source parameter cannot justify an erased operand.
pub(in crate::frontend) fn adapt_local(
    info: &ClassInfo,
    module: ModuleId,
    f: ast::StmtFunctionDef<'_>,
    sig: &mut Signature,
) -> bool {
    let Some(&expected) = info.forwarded_callbacks.get(&(module, f.name().range())) else {
        return false;
    };
    let Some((params, result)) = info.types.signature(expected) else {
        return false;
    };
    // The caller has already handled decorators before lifting the body.
    if sig.asynchronous
        || f.type_params().is_some()
        || f.parameters().first_vararg().is_some()
        || f.parameters().last_kwarg().is_some()
        || sig.params.len() != params.len()
        || !matches!(
            f.returns().map(|node| node.classify()),
            Some(ast::ExprKind::NoneLiteral(_))
        )
        || sig.returns != Type::None
        || result != Type::ObjectValue
    {
        return false;
    }
    for (formal, &ty) in sig.params.iter().zip(&params) {
        if !formal.kind.accepts_positional()
            || formal.default.is_some()
            || (formal.ty != ty
                && !(ty == Type::ObjectValue
                    && formal.ty == Type::Bool
                    && truth_only(f.body(), &formal.name)))
        {
            return false;
        }
    }
    for (i, (formal, ty)) in sig.params.iter_mut().zip(params).enumerate() {
        if formal.ty != ty {
            formal.ty = ty;
            if let Some(origin) = Arc::make_mut(&mut sig.parameter_declarations).get_mut(i) {
                *origin = ParameterOrigin::Unspecified;
            }
        }
    }
    sig.plain_source_signature = false;
    true
}
