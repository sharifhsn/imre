//! Closed call shapes: fixed tuple fields and fresh keyword displays need no dynamic ABI.

mod dispatch;
mod keywords;

use super::*;
use ruff_python_ast::token::TokenKind;
use ruff_python_ast::visitor::{
    Visitor, walk_except_handler, walk_expr, walk_keyword, walk_pattern, walk_stmt,
};

/// Share the ABI order across top-level and lifted functions. Both rest
/// parameters are local bindings, including when an outer variable has
/// the same name as the inner keyword dictionary.
pub(super) fn parameters(params: ast::Parameters<'_>) -> impl Iterator<Item = ast::Parameter<'_>> {
    params
        .iter_non_variadic()
        .chain(params.first_vararg())
        .chain(params.last_kwarg())
}

pub(super) fn project(
    b: &mut ast::Builder,
    value: syntax::ExprId,
    range: TextRange,
    index: usize,
    ctx: ast::ExprContext,
) -> syntax::ExprId {
    let slice = syntax::index(b, range, index);
    b.add(ast::build::ExprSubscript {
        range,
        value,
        slice,
        ctx,
    })
    .into()
}

/// A repeated key would discard an already evaluated expression. Leave it to the
/// ordinary unsupported-unpacking diagnostic rather than changing its effects.
fn keys(dict: ast::ExprDict<'_>) -> Option<Vec<String>> {
    let mut names = Vec::with_capacity(dict.items().len());
    for item in dict.items() {
        let ast::ExprKind::StringLiteral(key) = (item.key.as_ref()?).classify() else {
            return None;
        };
        let key = key.value().to_string();
        if names.contains(&key) {
            return None;
        }
        names.push(key);
    }
    Some(names)
}

fn keyword(
    b: &mut ast::Builder,
    name: &str,
    value: syntax::ExprId,
    value_range: TextRange,
    range: TextRange,
) -> syntax::KeywordId {
    // Inference identifies inline ** fields by their value span.
    let arg = Some(syntax::ident(b, value_range, name));
    b.add(ast::build::Keyword { range, arg, value })
}

impl Checker<'_> {
    /// Expand fresh keyword displays. Positional spreads use the ordinary binder.
    pub(super) fn expand_closed_call(
        &self,
        call: ast::ExprCall<'_>,
    ) -> Option<syntax::Syntax<ast::kind::ExprCall>> {
        if !call
            .arguments()
            .keywords()
            .iter()
            .any(|kw| kw.arg().is_none() && kw.value().is_dict_expr())
        {
            return None;
        }
        let mut b = ast::Builder::for_rewrite();
        let mut changed = false;
        let mut keywords = Vec::new();
        for kw in call.arguments().keywords() {
            if kw.arg().is_none()
                && let ast::ExprKind::Dict(dict) = kw.value().classify()
                && let Some(names) = keys(dict)
            {
                for (name, item) in names.iter().zip(dict.items()) {
                    let value = b.copy_node(item.value);
                    keywords.push(keyword(&mut b, name, value, item.value.range(), kw.range()));
                }
                changed = true;
            } else {
                keywords.push(b.copy_node(kw));
            }
        }
        changed.then(|| {
            let func = b.copy_node(call.func());
            let args: Vec<_> = call
                .arguments()
                .args()
                .iter()
                .map(|v| b.copy_node(v))
                .collect();
            let root = syntax::call(
                &mut b,
                call.range(),
                func,
                call.arguments().range(),
                args,
                keywords,
            );
            syntax::Syntax::finish(b, root)
        })
    }
}

/// A literal keyword display can carry a wider value into an annotated callee.
pub(super) fn has_keyword_displays(graph: &SourceGraph) -> bool {
    #[derive(Default)]
    struct Displays(bool);
    impl<'a> Visitor<'a> for Displays {
        fn visit_keyword(&mut self, kw: ast::Keyword<'a>) {
            if kw.arg().is_none() && kw.value().is_dict_expr() {
                self.0 = true;
            } else if !self.0 {
                walk_keyword(self, kw);
            }
        }
    }
    graph.modules.iter().any(|module| {
        module.source.contains("**") && {
            let mut found = Displays::default();
            module.parsed.syntax().body().iter().any(|stmt| {
                found.visit_stmt(stmt);
                found.0
            })
        }
    })
}

const KEYWORD_PACK: &str = "@keyword-tuple:";

fn packed_name(b: &mut ast::Builder, n: ast::ExprName<'_>) -> syntax::ExprId {
    syntax::name(b, n.range(), &format!("{KEYWORD_PACK}{}", n.id()), n.ctx())
}

/// Only the projections inserted for a proven fresh keyword mapping may carry
/// their observed dynamic argument type into inference.
pub(super) fn keyword_field(expr: ast::Expr<'_>) -> bool {
    matches!(expr.classify(), ast::ExprKind::Subscript(s) if matches!(&s.value().classify(),
        ast::ExprKind::Name(n) if n.id().starts_with(KEYWORD_PACK)))
}

/// Specialize the continuation of an exhaustive match that binds a function
/// and its arguments together. Only one arm or its continuation runs. Keeping
/// their native locals separate preserves correlations a tuple of unions loses.
pub(super) fn prepare(
    function: &mut Declaration<'_>,
    graph: &SourceGraph,
    module: ModuleId,
) -> (bool, bool) {
    let dispatch = dispatch::specialize(function, graph, module);
    let keywords = matches!(function, Declaration::Generated(_))
        || graph
            .session
            .tokens(&graph.modules[module].parsed)
            .in_range(function.range())
            .iter()
            .any(|token| token.kind() == TokenKind::DoubleStar);
    (
        dispatch,
        keywords && keywords::scalarize(function, graph, module),
    )
}

#[derive(Default)]
struct Mentions(HashSet<String>, bool);
impl<'a> Visitor<'a> for Mentions {
    fn visit_stmt(&mut self, stmt: ast::Stmt<'a>) {
        self.1 |= matches!(
            stmt.classify(),
            ast::StmtKind::FunctionDef(_) | ast::StmtKind::ClassDef(_)
        );
        walk_stmt(self, stmt.classify());
    }

    fn visit_expr(&mut self, expr: ast::Expr<'a>) {
        self.1 |= matches!(
            expr.classify(),
            ast::ExprKind::Lambda(_)
                | ast::ExprKind::Generator(_)
                | ast::ExprKind::ListComp(_)
                | ast::ExprKind::SetComp(_)
                | ast::ExprKind::DictComp(_)
        );
        if let ast::ExprKind::Name(n) = expr.classify() {
            self.0.insert(n.id().to_string());
        }
        walk_expr(self, expr.classify());
    }
}
