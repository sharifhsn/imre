//! Recognize exception constructors that store their inputs and forward them unchanged.
use super::*;
use ruff_python_ast::Rewriter;

pub(crate) fn private_field(class: &str, name: &str) -> Option<String> {
    let owner = class.trim_start_matches('_');
    (name.starts_with("__") && !name.ends_with("__") && !owner.is_empty())
        .then(|| format!("_{owner}{name}"))
}

/// Resolve private attributes in the declaring method before subclasses inherit it.
pub(crate) fn mangle_fields(
    class: &str,
    method: &mut MethodSource,
    include: impl Fn(&str) -> bool,
) {
    struct PrivateFields<'a, F>(&'a str, F);
    impl<F: Fn(&str) -> bool> Rewriter for PrivateFields<'_, F> {
        fn replace_expr(
            &mut self,
            builder: &mut ast::Builder,
            expr: ast::Expr<'_>,
        ) -> Option<ast::BuildId<ast::kind::Expr>> {
            let attr = expr.as_attribute_expr()?;
            let name = private_field(self.0, attr.attr().as_str())?;
            if !(self.1)(&name) {
                return None;
            }
            let value = builder.rewrite_node(attr.value(), self);
            let id = builder.intern_name(&name);
            let attr_id = builder.add(ast::build::Identifier {
                range: attr.attr().range(),
                id,
            });
            Some(
                builder
                    .add(ast::build::ExprAttribute {
                        range: expr.range(),
                        value,
                        attr: attr_id,
                        ctx: attr.ctx(),
                    })
                    .into(),
            )
        }
        fn replace_stmt(
            &mut self,
            builder: &mut ast::Builder,
            stmt: ast::Stmt<'_>,
        ) -> Option<ast::BuildId<ast::kind::Stmt>> {
            // A nested class establishes its own private-name scope.
            matches!(stmt.classify(), ast::StmtKind::ClassDef(_)).then(|| builder.copy_node(stmt))
        }
    }

    let mut private = PrivateFields(class, include);
    method.rewrite_body(|builder, body| {
        builder.map_list(body, |builder, stmt| {
            builder.rewrite_node(stmt, &mut private)
        })
    });
}

#[derive(Clone)]
pub(crate) struct ForwardingInitializer {
    pub owner: DefinitionId,
    pub receiver: String,
    pub parameters: Vec<(String, Option<crate::ir::Expr>)>,
    pub positional: usize,
    pub variadic: Option<String>,
    pub stores: Vec<(String, String)>,
    pub before_super: usize,
    /// A true flag expands this constructor's positional tail.
    pub arguments: Vec<(String, bool)>,
    pub keywords: Vec<(String, String)>,
}

impl ForwardingInitializer {
    /// Every source operation is either a parameter read, a field write or one lexical super call.
    pub(super) fn collect(
        graph: &SourceGraph,
        definition: DefinitionId,
        node: ast::StmtClassDef<'_>,
        parent: Option<&Class>,
    ) -> Option<Self> {
        let inherited = parent.and_then(|c| c.forwarder.as_ref());
        let source = &graph.modules[definition.module].source;
        if !node.decorator_list().is_empty()
            || node
                .body()
                .iter()
                .filter_map(ast::Stmt::as_function_def_stmt)
                .any(|method| {
                    !method.decorator_list().is_empty()
                        || matches!(
                            method.name().as_str(),
                            "__new__" | "__setattr__" | "__delattr__" | "__getattribute__"
                        )
                })
            || node
                .body()
                .iter()
                .any(|s| matches!(s.classify(), ast::StmtKind::AnnAssign(_)))
        {
            return None;
        }
        let Some(init) = node
            .body()
            .iter()
            .filter_map(ast::Stmt::as_function_def_stmt)
            .find(|f| f.name().as_str() == "__init__")
        else {
            return inherited.cloned();
        };
        let p = &init.parameters();
        if (p.first_vararg().is_none() && inherited.is_none())
            || p.last_kwarg().is_some()
            || p.first_vararg().is_some_and(|v| v.annotation().is_some())
            || p.iter_non_variadic()
                .next()
                .is_none_or(|p| p.default().is_some())
            || p.any_positional_only()
            || !init.decorator_list().is_empty()
            || init
                .returns()
                .is_some_and(|r| !matches!(r.classify(), ast::ExprKind::NoneLiteral(_)))
            || parent.is_some() && inherited.is_none()
            || p.iter_non_variadic()
                .skip(1)
                .any(|param| param.annotation().is_some())
        {
            return None;
        }
        let receiver = p.iter_non_variadic().next()?.name().as_str();
        let positional = (p.iter_positionals().count()).checked_sub(1)?;
        let parameters: Vec<_> = p
            .iter_non_variadic()
            .skip(1)
            .map(|p| {
                Some((
                    p.name().to_string(),
                    p.default()
                        .map(|d| crate::frontend::scalar_literal(d, source))
                        .transpose()
                        .ok()?,
                ))
            })
            .collect::<Option<_>>()?;
        let is_parameter = |name: &str| parameters.iter().any(|(n, _)| n == name);
        let variadic = p.first_vararg().map(|p| p.name().to_string());
        let mut stores = Vec::new();
        let mut forwarded = None;
        for line in init.body() {
            match line.classify() {
                ast::StmtKind::Pass(_) => {}
                ast::StmtKind::Expr(e) if e.value().is_string_literal_expr() => {}
                ast::StmtKind::Assign(a) => {
                    let [target] = a.targets().as_array()?;
                    let field = target.as_attribute_expr()?;
                    let input = a.value().as_name_expr()?.id();
                    if field.value().as_name_expr()?.id() != receiver || !is_parameter(input) {
                        return None;
                    }
                    let name = private_field(node.name().as_str(), field.attr().as_str())
                        .unwrap_or_else(|| field.attr().to_string());
                    stores.push((name, input.to_owned()));
                }
                ast::StmtKind::Expr(e) => {
                    let call = e.value().as_call_expr()?;
                    if forwarded.is_some() || !resolved_super_init(graph, definition.module, call) {
                        return None;
                    }
                    let mut arguments = Vec::new();
                    for arg in call.arguments().args() {
                        let (value, spread) = if let ast::ExprKind::Starred(star) = arg.classify() {
                            (star.value(), true)
                        } else {
                            (arg, false)
                        };
                        let name = value.as_name_expr()?.id();
                        if spread && variadic.as_deref() != Some(name)
                            || !spread && !is_parameter(name)
                        {
                            return None;
                        }
                        arguments.push((name.to_owned(), spread));
                    }
                    let mut keywords = Vec::new();
                    for keyword in call.arguments().keywords() {
                        let value = keyword.value().as_name_expr()?.id();
                        if !is_parameter(value) {
                            return None;
                        }
                        keywords.push((keyword.arg().as_ref()?.to_string(), value.to_owned()));
                    }
                    if inherited.is_none() && !keywords.is_empty() {
                        return None;
                    }
                    forwarded = Some((arguments, keywords, stores.len()));
                }
                _ => return None,
            }
        }
        let (arguments, keywords, before_super) = forwarded?;
        Some(Self {
            owner: definition,
            receiver: receiver.to_owned(),
            parameters,
            positional,
            variadic,
            stores,
            before_super,
            arguments,
            keywords,
        })
    }
}
