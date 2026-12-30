//! Carry a callback in its own typed slot through a closed forwarding
//! function. No function pointer passes through an erased dictionary.

use super::*;
use ruff_python_ast::visitor::transformer::{self, Transformer};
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
    call: Option<&'ast ast::ExprCall>,
    reads: usize,
    names: HashSet<String>,
    bound: HashSet<String>,
}

impl<'ast> Visitor<'ast> for Spread<'_, 'ast> {
    fn visit_body(&mut self, body: &'ast [ast::Stmt]) {
        self.bound.extend(crate::narrowing::assigned_names(body));
        ruff_python_ast::visitor::walk_body(self, body);
    }

    fn visit_stmt(&mut self, stmt: &'ast ast::Stmt) {
        match stmt {
            ast::Stmt::FunctionDef(f) => {
                self.bound.insert(f.name.to_string());
            }
            // Source-only names and dynamic namespace observations make
            // the split unsafe even when a load is absent from the AST.
            ast::Stmt::Import(_)
            | ast::Stmt::ImportFrom(_)
            | ast::Stmt::Global(_)
            | ast::Stmt::Nonlocal(_)
            | ast::Stmt::ClassDef(_)
            | ast::Stmt::TypeAlias(_) => {
                self.bound.insert(self.name.to_owned());
            }
            _ => {}
        }
        walk_stmt(self, stmt);
    }

    fn visit_parameter(&mut self, p: &'ast ast::Parameter) {
        self.bound.insert(p.name.to_string());
        walk_parameter(self, p);
    }

    fn visit_expr(&mut self, expr: &'ast ast::Expr) {
        if let ast::Expr::Name(n) = expr {
            self.reads += usize::from(n.id.as_str() == self.name);
            self.names.insert(n.id.to_string());
            if matches!(n.id.as_str(), "vars" | "locals" | "eval" | "exec" | "dir") {
                self.bound.insert(self.name.to_owned());
            }
            if n.ctx != ast::ExprContext::Load {
                self.bound.insert(n.id.to_string());
            }
        }
        if let ast::Expr::Call(call) = expr
            && let [kw] = call.arguments.keywords.as_ref()
            && kw.arg.is_none()
            && matches!(&kw.value,ast::Expr::Name(n) if n.id.as_str() == self.name)
        {
            self.call = Some(call);
        }
        walk_expr(self, expr);
    }
}

fn split(
    info: &ClassInfo,
    module: ModuleId,
    f: &ast::StmtFunctionDef,
    signature: &Signature,
) -> Option<(TextRange, Parameter)> {
    let entry = signature.keyword_entry.as_deref()?;
    let pack = f.parameters.kwarg.as_ref()?;
    if info.types.mapping(signature.params.last()?.ty)?.1 != Type::ObjectValue {
        return None;
    }
    let mut use_ = Spread {
        name: pack.name.as_str(),
        call: None,
        reads: 0,
        names: HashSet::new(),
        bound: HashSet::new(),
    };
    use_.visit_body(&f.body);
    let call = use_.call?;
    let ast::Expr::Name(callee) = &*call.func else {
        return None;
    };
    if use_.reads != 1 || use_.bound.contains(pack.name.as_str()) || calls::starred(call) {
        return None;
    }
    let class = if let Some(parameter) = signature
        .params
        .iter()
        .find(|p| p.name == callee.id.as_str())
    {
        // A typed class parameter can select only constructors whose fixed
        // signatures and defaults are checked by record_constructor_value.
        // Reject competing local bindings, including a child parameter.
        let mut competing = false;
        for stmt in &f.body {
            if let ast::Stmt::If(guard) = stmt
                && let [ast::Stmt::Assign(store)] = guard.body.as_slice()
                && let [ast::Expr::Name(lhs)] = store.targets.as_slice()
                && lhs.id == callee.id
                && guard.elif_else_clauses.is_empty()
            {
                continue;
            }
            let mut scope = Spread {
                name: callee.id.as_str(),
                call: None,
                reads: 0,
                names: HashSet::new(),
                bound: HashSet::new(),
            };
            scope.visit_body(std::slice::from_ref(stmt));
            competing |= scope.bound.contains(callee.id.as_str());
        }
        if competing {
            return None;
        }
        let ty = info.types.payload(parameter.ty).unwrap_or(parameter.ty);
        info.types.constructor_base(ty)?
    } else {
        if use_.bound.contains(callee.id.as_str()) {
            return None;
        }
        let Binding::Definition(owner) = info.graph.resolve(module, &call.func)? else {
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
        .skip(1 + call.arguments.args.len())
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
    Some((call.arguments.keywords[0].range, option))
}

struct Forward<'a>(TextRange, &'a str);

impl Transformer for Forward<'_> {
    fn visit_expr(&self, expr: &mut ast::Expr) {
        if let ast::Expr::Call(call) = expr
            && matches!(call.arguments.keywords.as_ref(), [kw] if kw.range == self.0)
        {
            call.arguments.keywords.insert(
                0,
                keyword(
                    self.1,
                    self.0,
                    ast::Expr::Name(ast::ExprName {
                        range: self.0,
                        node_index: ast::AtomicNodeIndex::NONE,
                        id: self.1.into(),
                        ctx: ast::ExprContext::Load,
                    }),
                ),
            );
        }
        transformer::walk_expr(self, expr);
    }
}

fn keyword(name: &str, range: TextRange, value: ast::Expr) -> ast::Keyword {
    ast::Keyword {
        range,
        node_index: ast::AtomicNodeIndex::NONE,
        arg: Some(ast::Identifier::new(name, range)),
        value,
    }
}

pub(in crate::frontend) fn prepare(
    info: &mut ClassInfo,
    inference: &inference::Inference,
    signatures: &mut HashMap<DefinitionId, Signature>,
    functions: &mut [(ModuleId, Cow<'_, ast::StmtFunctionDef>, Signature)],
    owners: &[DefinitionId],
) {
    let mut moved = HashMap::new();
    for ((module, node, sig), &owner) in functions.iter_mut().zip(owners) {
        if sig.method.is_some()
            || !node.decorator_list.is_empty()
            || sig.asynchronous
            || signatures.get(&owner).is_none_or(|s| s.id != sig.id)
        {
            continue;
        }
        let Some((range, parameter)) = split(info, *module, node, sig) else {
            continue;
        };
        let insert = node.parameters.iter_non_variadic_params().count();
        if !inference.insert_fixed_keyword(sig.id, insert, parameter.ty) {
            continue;
        }
        let f = node.to_mut();
        let name = parameter.name.as_str();
        if let Some(site) = f.body.iter().find_map(|stmt| match stmt {
            ast::Stmt::FunctionDef(inner)
                if inner.range.contains_range(range)
                    && inner.decorator_list.is_empty()
                    && !inner.is_async =>
            {
                Some(inner.name.range())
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
        f.parameters.kwonlyargs.push(ast::ParameterWithDefault {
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
        for stmt in &mut f.body {
            Forward(range, name).visit_stmt(stmt);
        }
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
            default_function(info.graph, *module, node, sig, &moved)
        {
            info.forwarded_callbacks.insert((*module, site), expected);
            // The only remaining use of the fresh mapping is the final
            // spread. The stable local function is already constructed.
            let f = node.to_mut();
            let mut body = f.body.to_vec();
            body.remove(body.len() - 2);
            let Some(ast::Stmt::Return(exit)) = body.last_mut() else {
                unreachable!()
            };
            let Some(ast::Expr::Call(call)) = exit.value.as_deref_mut() else {
                unreachable!()
            };
            call.arguments
                .keywords
                .insert(0, keyword(&kw, value.range(), value));
            f.body = body.into();
        }
    }
}

/// Only an absent key with a fresh dictionary, distinct earlier defaults
/// and a single final spread can bypass setdefault. The local function
/// is used once and is not visible to any other expression.
fn default_function(
    graph: &SourceGraph,
    module: ModuleId,
    f: &ast::StmtFunctionDef,
    sig: &Signature,
    moved: &HashMap<DefinitionId, (String, Type)>,
) -> Option<(String, ast::Expr, TextRange, Type)> {
    let entry = sig.keyword_entry.as_deref()?;
    let name = f.parameters.kwarg.as_ref()?.name.as_str();
    let mut uses = Spread {
        name,
        call: None,
        reads: 0,
        names: HashSet::new(),
        bound: HashSet::new(),
    };
    uses.visit_body(&f.body);
    if uses.bound.contains(name) {
        return None;
    }
    let [
        prefix @ ..,
        ast::Stmt::Expr(effect),
        ast::Stmt::Return(exit),
    ] = &*f.body
    else {
        return None;
    };
    let ast::Expr::Call(call) = exit.value.as_deref()? else {
        return None;
    };
    let ast::Expr::Name(target) = &*call.func else {
        return None;
    };
    let Binding::Definition(owner) = graph.resolve(module, &call.func)? else {
        return None;
    };
    let (key, expected) = moved.get(&owner)?;
    let [spread] = call.arguments.keywords.as_ref() else {
        return None;
    };
    let bound = crate::narrowing::assigned_names(&f.body);
    if entry.contains(key)
        || bound.contains(target.id.as_str())
        || closed_calls::parameters(&f.parameters).any(|p| p.name.as_str()==target.id.as_str())
        || spread.arg.is_some()
        || !matches!(&spread.value,ast::Expr::Name(n) if n.id.as_str()==name)
        || call.arguments.args.iter().any(|arg| !matches!(arg,ast::Expr::Name(n) if n.id.as_str()!=name)
            && !matches!(arg,ast::Expr::Starred(s) if matches!(&*s.value,ast::Expr::Name(n) if n.id.as_str()!=name)))
    {return None;}
    fn default_pair<'a>(expr: &'a ast::Expr, name: &str) -> Option<(String, &'a ast::Expr)> {
        let ast::Expr::Call(c) = expr else {
            return None;
        };
        let [ast::Expr::StringLiteral(k), value] = c.arguments.args.as_ref() else {
            return None;
        };
        if !c.arguments.keywords.is_empty()
            || value.is_starred_expr()
            || !matches!(&*c.func,ast::Expr::Attribute(a) if a.attr.as_str()=="setdefault" && matches!(&*a.value,ast::Expr::Name(n) if n.id.as_str()==name))
        {
            return None;
        }
        Some((k.value.to_string(), value))
    }
    let (stored, value) = default_pair(&effect.value, name)?;
    let ast::Expr::Name(local) = value else {
        return None;
    };
    if &stored != key
        || local.id.as_str() == name
        || local.id == target.id
        || closed_calls::parameters(&f.parameters).any(|p| p.name.as_str() == local.id.as_str())
    {
        return None;
    }
    let mut defined = None;
    let reads =
        |e: &ast::Expr| matches!(e, ast::Expr::Name(n) if n.id.as_str()==name || n.id==local.id);
    if call
        .arguments
        .args
        .iter()
        .any(|a| ast::helpers::any_over_expr(a, reads))
    {
        return None;
    }
    for statement in prefix {
        if let ast::Stmt::Expr(s) = statement
            && let Some((other, v)) = default_pair(&s.value, name)
        {
            if other == stored || ast::helpers::any_over_expr(v, reads) {
                return None;
            }
            continue;
        }
        if ast::helpers::any_over_body(std::slice::from_ref(statement), reads) {
            return None;
        }
        if let ast::Stmt::FunctionDef(inner) = statement
            && inner.name.as_str() == local.id.as_str()
        {
            if defined.is_some() || inner.is_async || !inner.decorator_list.is_empty() {
                return None;
            }
            defined = Some(inner.name.range());
        } else if crate::narrowing::assigned_names(std::slice::from_ref(statement))
            .contains(local.id.as_str())
        {
            return None;
        }
    }
    Some((stored, value.clone(), defined?, *expected))
}

/// A bool annotation does not imply conversion at a Python call boundary.
/// For a single-use local callback, check a truth-only parameter at the
/// receiving object ABI instead. Its tests still occur inside the body,
/// in order, and under the original short-circuit and exception edges.
fn truth_only(body: &[ast::Stmt], name: &str) -> bool {
    struct Uses<'a> {
        name: &'a str,
        allowed: HashSet<TextRange>,
        seen: bool,
        valid: bool,
    }
    impl Uses<'_> {
        fn test(&mut self, e: &ast::Expr) {
            match e {
                ast::Expr::Name(n) if n.id.as_str() == self.name => {
                    self.allowed.insert(n.range);
                }
                ast::Expr::BoolOp(op) => {
                    for v in &op.values {
                        self.test(v);
                    }
                }
                ast::Expr::UnaryOp(op) if op.op == ast::UnaryOp::Not => self.test(&op.operand),
                _ => {}
            }
        }
    }
    impl<'a> Visitor<'a> for Uses<'_> {
        fn visit_stmt(&mut self, stmt: &'a ast::Stmt) {
            match stmt {
                ast::Stmt::If(branch) => {
                    self.test(&branch.test);
                    for part in &branch.elif_else_clauses {
                        if let Some(test) = &part.test {
                            self.test(test);
                        }
                    }
                }
                ast::Stmt::While(w) => self.test(&w.test),
                ast::Stmt::Assert(a) => self.test(&a.test),
                ast::Stmt::FunctionDef(_) | ast::Stmt::ClassDef(_) => self.valid = false,
                _ => {}
            }
            walk_stmt(self, stmt);
        }
        fn visit_expr(&mut self, e: &'a ast::Expr) {
            if let ast::Expr::Name(n) = e
                && n.id.as_str() == self.name
            {
                self.seen = true;
                self.valid &= n.ctx == ast::ExprContext::Load && self.allowed.contains(&n.range);
            }
            walk_expr(self, e);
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
    f: &ast::StmtFunctionDef,
    sig: &mut Signature,
) -> bool {
    let Some(&expected) = info.forwarded_callbacks.get(&(module, f.name.range())) else {
        return false;
    };
    let Some((params, result)) = info.types.signature(expected) else {
        return false;
    };
    if sig.asynchronous
        || !f.decorator_list.is_empty()
        || f.type_params.is_some()
        || f.parameters.vararg.is_some()
        || f.parameters.kwarg.is_some()
        || sig.params.len() != params.len()
        || !matches!(f.returns.as_deref(), Some(ast::Expr::NoneLiteral(_)))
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
                    && truth_only(&f.body, &formal.name)))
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
