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
    fn visit_stmt(&mut self, stmt: &'a ast::Stmt) {
        match stmt {
            ast::Stmt::Return(_)
            | ast::Stmt::If(_)
            | ast::Stmt::Raise(_)
            | ast::Stmt::Expr(_)
            | ast::Stmt::Assign(_)
            | ast::Stmt::AugAssign(_)
            | ast::Stmt::Pass(_)
            | ast::Stmt::Assert(_) => walk_stmt(self, stmt),
            _ => self.0 = false,
        }
    }

    fn visit_expr(&mut self, expr: &'a ast::Expr) {
        match expr {
            ast::Expr::Lambda(_)
            | ast::Expr::Await(_)
            | ast::Expr::Yield(_)
            | ast::Expr::YieldFrom(_)
            | ast::Expr::Named(_) => self.0 = false,
            _ => walk_expr(self, expr),
        }
    }
}

/// Both variants have explicit annotations, no defaults and no variadic
/// parameters. Keep positional-only and keyword-only boundaries identical.
fn same_parameters(left: &ast::Parameters, right: &ast::Parameters) -> bool {
    fn signature(p: &ast::ParameterWithDefault) -> (&str, Option<ComparableExpr<'_>>) {
        (p.name().as_str(), p.annotation().map(ComparableExpr::from))
    }
    left.posonlyargs.len() == right.posonlyargs.len()
        && left.args.len() == right.args.len()
        && left
            .iter_non_variadic_params()
            .map(signature)
            .eq(right.iter_non_variadic_params().map(signature))
}

fn variant(suite: &[ast::Stmt]) -> Option<&ast::StmtFunctionDef> {
    let [ast::Stmt::FunctionDef(f)] = suite else {
        return None;
    };
    if f.is_async
        || !f.decorator_list.is_empty()
        || f.type_params.is_some()
        || f.returns.is_none()
        || f.parameters.vararg.is_some()
        || f.parameters.kwarg.is_some()
        || f.parameters
            .iter_non_variadic_params()
            .any(|p| p.default.is_some() || p.annotation().is_none())
    {
        return None;
    }
    let mut body = Body(true);
    body.visit_body(&f.body);
    // A binding local in only one arm could shadow another arm's free
    // variable. The common parameters already have identical local scope.
    if !body.0
        || narrowing::assigned_names(&f.body)
            .iter()
            .any(|n| !closed_calls::parameters(&f.parameters).any(|p| p.name.as_str() == n))
    {
        return None;
    }
    Some(f)
}

fn selector(name: &str, at: TextRange, ctx: ast::ExprContext) -> ast::Expr {
    ast::Expr::Name(ast::ExprName {
        node_index: ast::AtomicNodeIndex::NONE,
        range: at,
        id: name.into(),
        ctx,
    })
}

fn index(i: usize, at: TextRange) -> ast::Expr {
    ast::Expr::NumberLiteral(ast::ExprNumberLiteral {
        node_index: ast::AtomicNodeIndex::NONE,
        range: at,
        value: ast::Number::Int((i as u64).into()),
    })
}

fn choose(name: &str, i: usize, at: TextRange) -> ast::Suite {
    std::iter::once(ast::Stmt::Assign(ast::StmtAssign {
        node_index: ast::AtomicNodeIndex::NONE,
        range: at,
        targets: vec![selector(name, at, ast::ExprContext::Store)],
        value: Box::new(index(i, at)),
    }))
    .collect()
}

fn selected(name: &str, i: usize, at: TextRange) -> ast::Expr {
    ast::Expr::Compare(ast::ExprCompare {
        node_index: ast::AtomicNodeIndex::NONE,
        range: at,
        ops: Box::new([ast::CmpOp::Eq]),
        operands: Box::new([selector(name, at, ast::ExprContext::Load), index(i, at)]),
    })
}

fn lower(outer: &ast::StmtFunctionDef, pos: usize, branch: &ast::StmtIf) -> Option<[ast::Stmt; 2]> {
    if branch.elif_else_clauses.last()?.test.is_some() {
        return None;
    }
    let first = variant(&branch.body)?;
    let name = first.name.as_str();
    let before = &outer.body[..pos];
    let after = &outer.body[pos + 1..];
    if narrowing::assigned_names(before).contains(name)
        || narrowing::assigned_names(after).contains(name)
        || local_functions::reads_function_value(
            &outer.body,
            |e| matches!(e,ast::Expr::Name(n) if n.id == name),
            None,
            |_| true,
        )
    {
        return None;
    }
    let mut variants = vec![first];
    for clause in &branch.elif_else_clauses {
        let next = variant(&clause.body)?;
        if next.name.as_str() != name
            || !same_parameters(&next.parameters, &first.parameters)
            || next.returns.as_deref().map(ComparableExpr::from)
                != first.returns.as_deref().map(ComparableExpr::from)
        {
            return None;
        }
        variants.push(next);
    }
    // The lifted ABI loads all captures on entry. A binding defined only
    // on a particular path must not be forced for a different variant.
    let locals = narrowing::assigned_names(&outer.body);
    let mut defined: HashSet<_> = closed_calls::parameters(&outer.parameters)
        .map(|p| p.name.to_string())
        .collect();
    for stmt in before {
        match stmt {
            ast::Stmt::FunctionDef(f) => {
                defined.insert(f.name.to_string());
            }
            ast::Stmt::Assign(a) if let [ast::Expr::Name(n)] = a.targets.as_slice() => {
                defined.insert(n.id.to_string());
            }
            _ => {}
        }
    }
    let may_delete = narrowing::visit_assignments(&outer.body, &mut |_, _| {});
    for f in &variants {
        if comprehensions::function_reads(f)
            .iter()
            .any(|n| n == name || (locals.contains(n) && (!defined.contains(n) || may_delete)))
        {
            return None;
        }
    }
    let key = format!("@choice:{}", u32::from(branch.start()));
    let mut decide = branch.clone();
    let mut dispatch = branch.clone();
    let at = first.name.range();
    decide.body = choose(&key, 0, at);
    dispatch.node_index = ast::AtomicNodeIndex::NONE;
    dispatch.test = Box::new(selected(&key, 0, at));
    dispatch.body = first.body.clone();
    for (j, f) in variants.into_iter().skip(1).enumerate() {
        let at = f.name.range();
        decide.elif_else_clauses[j].body = choose(&key, j + 1, at);
        let arm = &mut dispatch.elif_else_clauses[j];
        arm.node_index = ast::AtomicNodeIndex::NONE;
        if arm.test.is_some() {
            arm.test = Some(selected(&key, j + 1, at));
        }
        arm.body = f.body.clone();
    }
    let mut merged = first.clone();
    merged.body = std::iter::once(ast::Stmt::If(dispatch)).collect();
    Some([ast::Stmt::If(decide), ast::Stmt::FunctionDef(merged)])
}

pub(super) fn prepare(outer: &ast::StmtFunctionDef) -> Option<ast::StmtFunctionDef> {
    if outer.is_async {
        return None;
    }
    let mut next = None;
    for (pos, stmt) in outer.body.iter().enumerate().rev() {
        if let ast::Stmt::If(branch) = stmt
            && let Some([selection, definition]) = lower(outer, pos, branch)
        {
            let result = next.get_or_insert_with(|| outer.clone());
            result.body[pos] = selection;
            result.body.insert(pos + 1, definition);
        }
    }
    next
}
