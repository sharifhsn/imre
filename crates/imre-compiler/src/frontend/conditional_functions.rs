//! Direct calls to a local selected by an exhaustive if/elif/else.
//!
//! The choice belongs to the definition, not to each call. Save an
//! unobservable ordinal and lift a single local with the common signature.
//! Leave the ordinary closure, argument, return and exception checks in
//! charge of the selected body. No Python function object can escape.

use super::*;
use ruff_python_ast::comparable::ComparableExpr;
use ruff_python_ast::visitor::{walk_expr, walk_stmt};

struct Body(bool);

impl<'a> Visitor<'a> for Body {
    fn visit_stmt(&mut self, stmt: ast::Stmt<'a>) {
        match stmt.classify() {
            ast::StmtKind::Return(_)
            | ast::StmtKind::If(_)
            | ast::StmtKind::Raise(_)
            | ast::StmtKind::Expr(_)
            | ast::StmtKind::Assign(_)
            | ast::StmtKind::AugAssign(_)
            | ast::StmtKind::Pass(_)
            | ast::StmtKind::Assert(_) => walk_stmt(self, stmt.classify()),
            _ => self.0 = false,
        }
    }

    fn visit_expr(&mut self, expr: ast::Expr<'a>) {
        match expr.classify() {
            ast::ExprKind::Lambda(_)
            | ast::ExprKind::Await(_)
            | ast::ExprKind::Yield(_)
            | ast::ExprKind::YieldFrom(_)
            | ast::ExprKind::Named(_) => self.0 = false,
            _ => walk_expr(self, expr.classify()),
        }
    }
}

/// Both variants have explicit annotations, no defaults and no variadic
/// parameters. Keep positional-only and keyword-only boundaries identical.
fn same_parameters(left: ast::Parameters<'_>, right: ast::Parameters<'_>) -> bool {
    fn signature(p: ast::Parameter<'_>) -> (&str, Option<ComparableExpr<'_>>) {
        (p.name().as_str(), p.annotation().map(ComparableExpr::from))
    }
    left.iter_positionals()
        .take_while(|p| p.is_positional_only())
        .count()
        == right
            .iter_positionals()
            .take_while(|p| p.is_positional_only())
            .count()
        && left.iter_positional_or_keyword().count() == right.iter_positional_or_keyword().count()
        && left
            .iter_non_variadic()
            .map(signature)
            .eq(right.iter_non_variadic().map(signature))
}

fn variant(suite: ast::Suite<'_>) -> Option<ast::StmtFunctionDef<'_>> {
    let Some([ast::StmtKind::FunctionDef(f)]) = suite
        .as_array()
        .map(|nodes| nodes.map(|node| node.classify()))
    else {
        return None;
    };
    if f.is_async()
        || !f.decorator_list().is_empty()
        || f.type_params().is_some()
        || f.returns().is_none()
        || f.parameters().first_vararg().is_some()
        || f.parameters().last_kwarg().is_some()
        || f.parameters()
            .iter_non_variadic()
            .any(|p| p.default().is_some() || p.annotation().is_none())
    {
        return None;
    }
    let mut body = Body(true);
    body.visit_body(f.body());
    // A binding local in only one arm could shadow another arm's free
    // variable. The common parameters already have identical local scope.
    if !body.0
        || narrowing::assigned_names(f.body())
            .iter()
            .any(|n| !closed_calls::parameters(f.parameters()).any(|p| p.name().as_str() == n))
    {
        return None;
    }
    Some(f)
}

fn choose(b: &mut ast::Builder, name: &str, i: usize, range: TextRange) -> syntax::StmtList {
    let target = syntax::name(b, range, name, ast::ExprContext::Store);
    let value = syntax::index(b, range, i);
    let store = syntax::assign(b, range, target, value);
    b.list([store])
}

fn selected(b: &mut ast::Builder, name: &str, i: usize, range: TextRange) -> syntax::ExprId {
    let selector = syntax::load(b, range, name);
    let value = syntax::index(b, range, i);
    let operands = b.list([selector, value]);
    let ops = b.list([ast::CmpOp::Eq]);
    b.add(ast::build::ExprCompare {
        range,
        ops,
        operands,
    })
    .into()
}

fn lower(
    b: &mut ast::Builder,
    outer: ast::StmtFunctionDef<'_>,
    pos: usize,
    branch: ast::StmtIf<'_>,
) -> Option<[syntax::StmtId; 2]> {
    if branch.elif_else_clauses().last()?.test().is_some() {
        return None;
    }
    let first = variant(branch.body())?;
    let name = first.name().as_str();
    let before = outer.body().slice(..pos);
    let after = &outer.body().slice(pos + 1..);
    if narrowing::assigned_names(before).contains(name)
        || narrowing::assigned_names(*after).contains(name)
        || local_functions::reads_function_value(
            outer.body(),
            |e| matches!(e.classify(),ast::ExprKind::Name(n) if n.id() == name),
            None,
            |_| true,
        )
    {
        return None;
    }
    let mut variants = vec![first];
    for clause in branch.elif_else_clauses() {
        let next = variant(clause.body())?;
        if next.name().as_str() != name
            || !same_parameters(next.parameters(), first.parameters())
            || next.returns().map(ComparableExpr::from) != first.returns().map(ComparableExpr::from)
        {
            return None;
        }
        variants.push(next);
    }
    // The lifted ABI loads all captures on entry. A binding defined only
    // on a particular path must not be forced for a different variant.
    let locals = narrowing::assigned_names(outer.body());
    let mut defined: HashSet<_> = closed_calls::parameters(outer.parameters())
        .map(|p| p.name().to_string())
        .collect();
    for stmt in before {
        match stmt.classify() {
            ast::StmtKind::FunctionDef(f) => {
                defined.insert(f.name().to_string());
            }
            ast::StmtKind::Assign(a)
                if let Some([ast::ExprKind::Name(n)]) = a
                    .targets()
                    .as_array()
                    .map(|nodes| nodes.map(|node| node.classify())) =>
            {
                defined.insert(n.id().to_string());
            }
            _ => {}
        }
    }
    let may_delete = narrowing::visit_assignments(outer.body(), &mut |_, _| {});
    for f in &variants {
        if comprehensions::function_reads(*f)
            .iter()
            .any(|n| n == name || (locals.contains(n) && (!defined.contains(n) || may_delete)))
        {
            return None;
        }
    }
    let key = format!("@choice:{}", u32::from(branch.start()));
    let at = first.name().range();
    let mut choices = Vec::new();
    let mut implementations = Vec::new();
    for (j, (arm, f)) in branch
        .elif_else_clauses()
        .iter()
        .zip(variants.into_iter().skip(1))
        .enumerate()
    {
        let range = arm.range();
        let at = f.name().range();
        let test = arm.test().map(|test| b.copy_node(test));
        let body = choose(b, &key, j + 1, at);
        choices.push(b.add(ast::build::ElifElseClause { range, test, body }));
        let test = arm.test().map(|_| selected(b, &key, j + 1, at));
        let body = b.copy_nodes(f.body());
        implementations.push(b.add(ast::build::ElifElseClause { range, test, body }));
    }
    let range = branch.range();
    let test = b.copy_node(branch.test());
    let body = choose(b, &key, 0, at);
    let elif_else_clauses = b.list(choices);
    let decide = b.add(ast::build::StmtIf {
        range,
        test,
        body,
        elif_else_clauses,
    });
    let test = selected(b, &key, 0, at);
    let body = b.copy_nodes(first.body());
    let elif_else_clauses = b.list(implementations);
    let dispatch: syntax::StmtId = b
        .add(ast::build::StmtIf {
            range,
            test,
            body,
            elif_else_clauses,
        })
        .into();
    let body = b.list([dispatch]);
    let merged = crate::classes::copy_function_signature(b, first, body);
    Some([decide.into(), b.add(merged).into()])
}

pub(super) fn prepare(outer: ast::StmtFunctionDef<'_>) -> Option<Declaration<'static>> {
    if outer.is_async() {
        return None;
    }
    let mut edits = None;
    for (pos, stmt) in outer.body().iter().enumerate() {
        let ast::StmtKind::If(branch) = stmt.classify() else {
            continue;
        };
        let (edit, changes) = edits.get_or_insert_with(|| (FunctionEdit::new(outer), Vec::new()));
        if let Some(replacement) = lower(&mut edit.builder, outer, pos, branch) {
            changes.push((pos, replacement));
        }
    }
    let (mut edit, changes) = edits?;
    if changes.is_empty() {
        return None;
    }
    let mut body = Vec::with_capacity(outer.body().len() + changes.len());
    let mut changes = changes.into_iter().peekable();
    for (pos, stmt) in outer.body().iter().enumerate() {
        if let Some((_, pair)) = changes.next_if(|(index, _)| *index == pos) {
            body.extend(pair);
        } else {
            body.push(edit.builder.copy_node(stmt));
        }
    }
    edit.body = Some(edit.builder.list(body));
    Some(edit.finish())
}
