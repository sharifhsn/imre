//! Keep correlated callable and argument alternatives together across a finite dispatch.

use super::*;

/// Besides separating native locals, a statically chosen callable retains its
/// parameter names and defaults. Replace a call only while the binding is known.
struct Aliases<'a> {
    locals: HashMap<String, ast::name::Name>,
    callees: HashMap<String, ast::Expr<'a>>,
}
impl ast::Rewriter for Aliases<'_> {
    fn replace_expr(
        &mut self,
        b: &mut ast::Builder,
        expr: ast::Expr<'_>,
    ) -> Option<syntax::ExprId> {
        if let Some(call) = expr.as_call_expr()
            && let Some(n) = call.func().as_name_expr()
            && let Some(&callee) = self.callees.get(n.id())
        {
            return Some(syntax::replace_callee(b, call, callee, self));
        }
        let n = expr.as_name_expr()?;
        let alias = self.locals.get(n.id())?;
        Some(syntax::name(b, n.range(), alias.as_str(), n.ctx()))
    }
}

/// Returns the per-arm locals for one complete branch table, or leaves the
/// ordinary checker in control when any binding can change before the call.
fn dispatch_plans<'a>(
    graph: &SourceGraph,
    module: ModuleId,
    branch: ast::StmtMatch<'a>,
    tail: ast::Suite<'_>,
    prior: &HashSet<String>,
    writes: &HashSet<String>,
) -> Option<Vec<Option<Aliases<'a>>>> {
    let wildcard = |p: ast::Pattern<'_>| {
        matches!(p.classify(), ast::PatternKind::MatchAs(v)
        if v.pattern().is_none() && v.name().is_none())
    };
    if !branch
        .cases()
        .last()
        .is_some_and(|case| wildcard(case.pattern()))
        || branch.cases().iter().any(|case| {
            case.guard().is_some()
                || !(wildcard(case.pattern())
                    || matches!(
                        case.pattern().classify(),
                        ast::PatternKind::MatchValue(_) | ast::PatternKind::MatchSingleton(_)
                    ))
        })
    {
        return None;
    }
    let mut mentioned = Mentions::default();
    mentioned.visit_body(tail);
    if mentioned.1 {
        return None;
    } // A nested scope may bind or capture a selected name.
    // A match keeps the saved subject alive through its case. Moving the tail
    // inside that case cannot extend a visible lifetime if the original local
    // is still bound for the entire tail.
    let subject = branch.subject().as_name_expr()?.id();
    let rebound = narrowing::assigned_names(tail);
    if rebound.contains(subject) || narrowing::deleted_names(tail).contains(subject) {
        return None;
    }
    let mut names = None;
    let mut plans = Vec::new();
    for (arm, case) in branch.cases().iter().enumerate() {
        if matches!(
            case.body()
                .as_array()
                .map(|nodes| nodes.map(|node| node.classify())),
            Some([ast::StmtKind::Raise(_) | ast::StmtKind::Return(_)])
        ) {
            plans.push(None);
            continue;
        }
        let Some([ast::StmtKind::Assign(a)]) = case
            .body()
            .as_array()
            .map(|nodes| nodes.map(|node| node.classify()))
        else {
            return None;
        };
        let Some([ast::ExprKind::Tuple(targets)]) = a
            .targets()
            .as_array()
            .map(|nodes| nodes.map(|node| node.classify()))
        else {
            return None;
        };
        let ast::ExprKind::Tuple(values) = a.value().classify() else {
            return None;
        };
        let targets: Vec<_> = targets
            .elts()
            .iter()
            .map(|e| Some(e.as_name_expr()?.id().to_string()))
            .collect::<Option<_>>()?;
        let mut rhs = Mentions::default();
        rhs.visit_expr(a.value());
        if targets.len() != values.elts().len()
            || rhs.1
            || targets
                .iter()
                .any(|n| prior.contains(n) || rebound.contains(n) || rhs.0.contains(n))
            || targets.iter().collect::<HashSet<_>>().len() != targets.len()
            || names.as_ref().is_some_and(|ns| ns != &targets)
        {
            return None;
        }
        let mut callees = HashMap::new();
        for (target, value) in targets.iter().zip(values.elts()) {
            if let ast::ExprKind::Name(n) = value.classify()
                && !writes.contains(n.id())
                && !prior.contains(n.id())
                && let Some(Binding::Definition(id)) = graph.resolve(module, value)
                && matches!(
                    graph.modules[id.module]
                        .parsed
                        .syntax()
                        .body()
                        .at(id.statement)
                        .classify(),
                    ast::StmtKind::FunctionDef(_)
                )
            {
                callees.insert(target.clone(), value);
            }
        }
        if callees.is_empty() {
            return None;
        }
        names = Some(targets.clone());
        let locals = targets
            .into_iter()
            .map(|n| {
                let private = format!("@match{}:{arm}:{n}", branch.start().to_u32()).into();
                (n, private)
            })
            .collect();
        plans.push(Some(Aliases { locals, callees }));
    }
    (plans.iter().flatten().count() >= 2).then_some(plans)
}

pub(super) fn specialize(
    function: &mut Declaration<'_>,
    graph: &SourceGraph,
    module: ModuleId,
) -> bool {
    let mut prior = Mentions::default();
    prior
        .0
        .extend(parameters(function.node().parameters()).map(|p| p.name().to_string()));
    let mut writes = None;
    let mut visited = 0;
    for index in 0..function.node().body().len().saturating_sub(1) {
        let ast::StmtKind::Match(branch) = function.node().body().at(index).classify() else {
            continue;
        };
        prior.visit_body(function.node().body().slice(visited..index));
        visited = index;
        if let Some(plans) = dispatch_plans(
            graph,
            module,
            branch,
            function.node().body().slice(index + 1..),
            &prior.0,
            writes.get_or_insert_with(|| narrowing::assigned_names(function.node().body())),
        ) {
            let mut edit = FunctionEdit::new(function.node());
            let b = &mut edit.builder;
            let suite = edit.source.body();
            let tail = suite.slice(index + 1..);
            let mut body: Vec<syntax::StmtId> = suite
                .slice(..index)
                .iter()
                .map(|s| b.copy_node(s))
                .collect();
            let subject = b.copy_node(branch.subject());
            let cases = b.map_list(branch.cases().iter().zip(plans), |b, (case, plan)| {
                let Some(mut plan) = plan else {
                    return b.copy_node(case);
                };
                let pattern = b.copy_node(case.pattern());
                let guard = case.guard().map(|g| b.copy_node(g));
                let body = b.map_list(case.body().iter().chain(tail), |b, s| {
                    b.rewrite_node(s, &mut plan)
                });
                b.add(ast::build::MatchCase {
                    range: case.range(),
                    pattern,
                    guard,
                    body,
                })
            });
            body.push(
                b.add(ast::build::StmtMatch {
                    range: branch.range(),
                    subject,
                    cases,
                })
                .into(),
            );
            edit.body = Some(b.list(body));
            *function = edit.finish();
            return true;
        }
    }
    false
}
