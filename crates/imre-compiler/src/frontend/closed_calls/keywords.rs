//! Scalar replacement for fresh, nonescaping keyword dictionaries.

use super::*;

/// A fresh dictionary used only as **kwargs is a fixed tuple of evaluated
/// values. Preserve its construction point even when later assignments rebind
/// the original value names.
#[derive(Default)]
struct KeywordUses {
    assigned: HashMap<String, Vec<String>>,
    expanded: HashSet<String>,
    escaped: HashSet<String>,
    excluded: Vec<TextRange>,
}

impl KeywordUses {
    fn assign(&mut self, target: ast::Expr<'_>, value: ast::Expr<'_>) {
        match (target.classify(), value.classify()) {
            (ast::ExprKind::Name(n), ast::ExprKind::Dict(d)) if let Some(keys) = keys(d) => {
                if self.assigned.insert(n.id().to_string(), keys).is_some() {
                    self.escaped.insert(n.id().to_string());
                }
                self.visit_expr(value);
            }
            (ast::ExprKind::Tuple(t), ast::ExprKind::Tuple(v))
                if t.elts().len() == v.elts().len() =>
            {
                for (t, v) in t.elts().iter().zip(v.elts()) {
                    self.assign(t, v);
                }
            }
            _ => {
                self.visit_expr(target);
                self.visit_expr(value);
            }
        }
    }
}

impl<'a> Visitor<'a> for KeywordUses {
    fn visit_expr(&mut self, expr: ast::Expr<'a>) {
        if matches!(
            expr.classify(),
            ast::ExprKind::Lambda(_)
                | ast::ExprKind::ListComp(_)
                | ast::ExprKind::SetComp(_)
                | ast::ExprKind::DictComp(_)
                | ast::ExprKind::Generator(_)
        ) {
            let mut names = Mentions::default();
            names.visit_expr(expr);
            self.escaped.extend(names.0);
            return;
        }
        if let ast::ExprKind::Name(n) = expr.classify() {
            self.escaped.insert(n.id().to_string());
        }
        walk_expr(self, expr.classify());
    }
    fn visit_stmt(&mut self, stmt: ast::Stmt<'a>) {
        if self.excluded.iter().any(|r| r.contains_range(stmt.range())) {
            return;
        }
        if let ast::StmtKind::ClassDef(class) = stmt.classify() {
            self.escaped.insert(class.name().to_string());
        }
        if let ast::StmtKind::FunctionDef(function) = stmt.classify() {
            self.escaped.insert(function.name().to_string());
        }
        if matches!(
            stmt.classify(),
            ast::StmtKind::FunctionDef(_) | ast::StmtKind::ClassDef(_)
        ) {
            let mut names = Mentions::default();
            names.visit_stmt(stmt);
            self.escaped.extend(names.0);
            return;
        }
        if let ast::StmtKind::Assign(a) = stmt.classify()
            && let Some([target]) = a.targets().as_array()
        {
            self.assign(target, a.value());
        } else {
            walk_stmt(self, stmt.classify());
        }
    }
    fn visit_except_handler(&mut self, handler: ast::ExceptHandler<'a>) {
        let h = handler;
        if let Some(n) = &h.name() {
            self.escaped.insert(n.to_string());
        }
        walk_except_handler(self, handler);
    }
    fn visit_pattern(&mut self, pattern: ast::Pattern<'a>) {
        let binding = match pattern.classify() {
            ast::PatternKind::MatchAs(p) => p.name(),
            ast::PatternKind::MatchStar(p) => p.name(),
            ast::PatternKind::MatchMapping(p) => p.rest(),
            _ => None,
        };
        if let Some(n) = binding {
            self.escaped.insert(n.to_string());
        }
        walk_pattern(self, pattern.classify());
    }
    fn visit_keyword(&mut self, kw: ast::Keyword<'a>) {
        if kw.arg().is_none()
            && let ast::ExprKind::Name(n) = kw.value().classify()
        {
            self.expanded.insert(n.id().to_string());
        } else {
            walk_keyword(self, kw);
        }
    }
}

struct KeywordTuples(HashMap<String, Vec<String>>);
impl KeywordTuples {
    fn assign(
        &mut self,
        b: &mut ast::Builder,
        target: ast::Expr<'_>,
        value: ast::Expr<'_>,
    ) -> (syntax::ExprId, syntax::ExprId) {
        match (target.classify(), value.classify()) {
            (ast::ExprKind::Name(n), ast::ExprKind::Dict(d)) if self.0.contains_key(n.id()) => {
                let target = packed_name(b, n);
                let elts = b.map_list(d.items(), |b, item| b.rewrite_node(item.value, self));
                let value = b
                    .add(ast::build::ExprTuple {
                        range: d.range(),
                        ctx: ast::ExprContext::Load,
                        parenthesized: true,
                        elts,
                    })
                    .into();
                (target, value)
            }
            (ast::ExprKind::Tuple(t), ast::ExprKind::Tuple(v))
                if t.elts().len() == v.elts().len() =>
            {
                let (targets, values): (Vec<_>, Vec<_>) = t
                    .elts()
                    .iter()
                    .zip(v.elts())
                    .map(|(a, c)| self.assign(b, a, c))
                    .unzip();
                let mut tuple = |source: ast::ExprTuple<'_>, elements: Vec<syntax::ExprId>| {
                    let elts = b.list(elements);
                    b.add(ast::build::ExprTuple {
                        range: source.range(),
                        ctx: source.ctx(),
                        parenthesized: source.parenthesized(),
                        elts,
                    })
                    .into()
                };
                (tuple(t, targets), tuple(v, values))
            }
            _ => (b.rewrite_node(target, self), b.rewrite_node(value, self)),
        }
    }
}

impl ast::Rewriter for KeywordTuples {
    fn replace_stmt(
        &mut self,
        b: &mut ast::Builder,
        stmt: ast::Stmt<'_>,
    ) -> Option<syntax::StmtId> {
        match stmt.classify() {
            ast::StmtKind::FunctionDef(_) | ast::StmtKind::ClassDef(_) => Some(b.copy_node(stmt)),
            ast::StmtKind::Assign(a) if let Some([target]) = a.targets().as_array() => {
                let (target, value) = self.assign(b, target, a.value());
                Some(syntax::assign(b, a.range(), target, value))
            }
            _ => None,
        }
    }

    fn replace_expr(
        &mut self,
        b: &mut ast::Builder,
        expr: ast::Expr<'_>,
    ) -> Option<syntax::ExprId> {
        let call = expr.as_call_expr()?;
        if !call
            .arguments()
            .keywords()
            .iter()
            .any(|k| k.arg().is_none())
        {
            return None;
        }
        let func = b.rewrite_node(call.func(), self);
        let mut args: Vec<_> = call
            .arguments()
            .args()
            .iter()
            .map(|a| b.rewrite_node(a, self))
            .collect();
        let mut keywords = Vec::new();
        for kw in call.arguments().keywords() {
            if kw.arg().is_none()
                && let Some(n) = kw.value().as_name_expr()
                && let Some(names) = self.0.get(n.id())
            {
                if names.is_empty() {
                    // Keep an actual use so definite assignment is still checked.
                    let value = packed_name(b, n);
                    args.push(
                        b.add(ast::build::ExprStarred {
                            range: kw.range(),
                            value,
                            ctx: ast::ExprContext::Load,
                        })
                        .into(),
                    );
                } else {
                    for (i, name) in names.iter().enumerate() {
                        let reference = packed_name(b, n);
                        let value = project(b, reference, n.range(), i, ast::ExprContext::Load);
                        keywords.push(keyword(b, name, value, n.range(), kw.range()));
                    }
                }
            } else {
                keywords.push(b.rewrite_node(kw, self));
            }
        }
        Some(
            syntax::call(
                b,
                call.range(),
                func,
                call.arguments().range(),
                args,
                keywords,
            )
            .into(),
        )
    }
}

pub(super) fn scalarize(
    function: &mut Declaration<'_>,
    graph: &SourceGraph,
    module: ModuleId,
) -> bool {
    let mut scan = KeywordUses {
        excluded: graph.entry_profile.ranges(module).collect(),
        ..Default::default()
    };
    // This scan is about Python bindings, not native ABI order. Both
    // *args and **kwargs already have a value on entry. A later display
    // cannot replace reads before or on a path around that assignment.
    for p in function.node().parameters().items() {
        scan.escaped.insert(p.name().to_string());
    }
    scan.visit_body(function.node().body());
    scan.assigned
        .retain(|name, _| scan.expanded.contains(name) && !scan.escaped.contains(name));
    if scan.assigned.is_empty() {
        return false;
    }
    function.rewrite_body(&mut KeywordTuples(scan.assigned));
    true
}
