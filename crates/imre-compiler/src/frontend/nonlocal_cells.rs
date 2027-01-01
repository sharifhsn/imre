//! Shared lexical cells for synchronous, directly called local functions.
//!
//! Box a dominated scalar binding once. The private one-element native
//! list supplies a mutable, refcounted word already understood by alias,
//! effect and lifetime analysis. Every source access goes through index
//! zero. In particular a failed call must leave earlier writes visible.
//! No Python operand can obtain the owner or change its length.

use super::*;
use ruff_python_ast::visitor::{Visitor, walk_except_handler, walk_expr, walk_stmt};

/// Verify an entire lexical scope, including unreachable stores. Unsupported
/// bindings fall through to the ordinary nonlocal diagnostic. Stores in a
/// sibling without its own declaration would shadow the outer variable.
struct Scope<'a> {
    cells: &'a HashMap<String, TextRange>,
    writable: &'a HashMap<String, TextRange>,
    stores: HashSet<TextRange>,
    valid: bool,
}

impl<'a> Scope<'a> {
    fn new(
        cells: &'a HashMap<String, TextRange>,
        writable: &'a HashMap<String, TextRange>,
    ) -> Self {
        Self {
            cells,
            writable,
            stores: HashSet::new(),
            valid: true,
        }
    }
}

impl<'ast> Visitor<'ast> for Scope<'_> {
    fn visit_stmt(&mut self, stmt: ast::Stmt<'ast>) {
        match stmt.classify() {
            ast::StmtKind::Assign(a)
                if let Some([ast::ExprKind::Name(target)]) = a
                    .targets()
                    .as_array()
                    .map(|nodes| nodes.map(|node| node.classify()))
                    && self.writable.contains_key(target.id()) =>
            {
                self.stores.insert(target.range());
            }
            // Only direct children and direct declarations are handled by
            // the outer pass. Imports and match targets can bind identifiers
            // without a corresponding ExprName store.
            ast::StmtKind::FunctionDef(_)
            | ast::StmtKind::ClassDef(_)
            | ast::StmtKind::Import(_)
            | ast::StmtKind::ImportFrom(_)
            | ast::StmtKind::Match(_)
            | ast::StmtKind::Global(_)
            | ast::StmtKind::Nonlocal(_)
            | ast::StmtKind::TypeAlias(_) => {
                self.valid = false;
                return;
            }
            _ => {}
        }
        walk_stmt(self, stmt.classify())
    }

    fn visit_except_handler(&mut self, handler: ast::ExceptHandler<'ast>) {
        let h = handler;
        if h.name()
            .as_ref()
            .is_some_and(|name| self.cells.contains_key(name.as_str()))
        {
            self.valid = false;
        }
        walk_except_handler(self, handler)
    }

    fn visit_expr(&mut self, e: ast::Expr<'ast>) {
        match e.classify() {
            ast::ExprKind::Name(n) => {
                if matches!(
                    n.id(),
                    "locals" | "globals" | "vars" | "dir" | "eval" | "exec"
                ) {
                    self.valid = false;
                }
                if let Some(start) = self.cells.get(n.id()) {
                    // A syntactic read or store before a declaration is
                    // illegal, including when that path is unreachable.
                    self.valid &= self
                        .writable
                        .get(n.id())
                        .is_none_or(|decl| n.start() >= decl.start());
                    self.valid &= n.start() >= start.start()
                        && (n.ctx() == ast::ExprContext::Load
                            || n.ctx() == ast::ExprContext::Store
                                && self.stores.remove(&n.range()));
                }
            }
            ast::ExprKind::Attribute(a)
                if matches!(
                    a.attr().as_str(),
                    "_getframe"
                        | "currentframe"
                        | "f_locals"
                        | "__closure__"
                        | "__code__"
                        | "locals"
                        | "vars"
                        | "eval"
                        | "exec"
                ) =>
            {
                self.valid = false
            }
            ast::ExprKind::Lambda(_)
            | ast::ExprKind::Generator(_)
            | ast::ExprKind::Yield(_)
            | ast::ExprKind::YieldFrom(_)
            | ast::ExprKind::Await(_) => {
                self.valid = false;
                return;
            }
            _ => {}
        }
        walk_expr(self, e.classify())
    }
}

fn declarations(suite: ast::Suite<'_>) -> HashMap<String, TextRange> {
    suite
        .iter()
        .filter_map(|s| {
            if let ast::StmtKind::Nonlocal(n) = s.classify() {
                Some(n.names())
            } else {
                None
            }
        })
        .flatten()
        .map(|name| (name.to_string(), name.range()))
        .collect()
}

fn shadowed(f: ast::StmtFunctionDef<'_>, names: &HashSet<String>) -> bool {
    closed_calls::parameters(f.parameters()).any(|p| names.contains(p.name().as_str()))
}

pub(super) fn prepare(definition: ast::StmtFunctionDef<'_>) -> Option<Declaration<'static>> {
    let body = definition.body();
    let names: HashSet<_> = body
        .iter()
        .filter_map(ast::Stmt::as_function_def_stmt)
        .flat_map(|child| declarations(child.body()).into_keys())
        .collect();
    if names.is_empty() || definition.is_async() || shadowed(definition, &names) {
        return None;
    }

    // Each cell is born at an unconditional, non-recursive binding. Other
    // initializers and unbound reads require an explicit empty-cell state.
    let mut cells = HashMap::new();
    for s in body {
        if let ast::StmtKind::Assign(init) = s.classify()
            && let Some([ast::ExprKind::Name(n)]) = init
                .targets()
                .as_array()
                .map(|nodes| nodes.map(|node| node.classify()))
            && names.contains(n.id())
            && (matches!(
                init.value().classify(),
                ast::ExprKind::BooleanLiteral(_)
                    | ast::ExprKind::StringLiteral(_)
                    | ast::ExprKind::BytesLiteral(_)
            ) || matches!(init.value().classify(),ast::ExprKind::NumberLiteral(n) if matches!(n.value(),ast::Number::Int(_))))
        {
            cells.entry(n.id().to_string()).or_insert(n.range());
        }
    }
    if cells.len() != names.len() {
        return None;
    }
    let mut outer = Scope::new(&cells, &cells);
    for s in body {
        let ast::StmtKind::FunctionDef(f) = s.classify() else {
            outer.visit_stmt(s);
            continue;
        };
        if f.is_async()
            || f.type_params().is_some()
            || !f.decorator_list().is_empty()
            || names.contains(f.name().as_str())
            || shadowed(f, &names)
            || f.parameters()
                .iter_non_variadic()
                .any(|p| p.default().is_some())
            || local_functions::reads_function_value(
                body,
                |e| matches!(e.classify(),ast::ExprKind::Name(n) if n.id()==f.name().as_str()),
                None,
                |_| true,
            )
        {
            return None;
        }
        let observes_cell = |e: ast::Expr<'_>| {
            ast::helpers::any_over_expr(
                e,
                |v| matches!(v.classify(),ast::ExprKind::Name(n) if names.contains(n.id())),
            )
        };
        if f.returns().is_some_and(observes_cell)
            || closed_calls::parameters(f.parameters())
                .any(|p| p.annotation().is_some_and(observes_cell))
        {
            return None;
        }
        let writable = declarations(f.body());
        let mut inner = Scope::new(&cells, &writable);
        for stmt in f.body() {
            if !matches!(stmt.classify(), ast::StmtKind::Nonlocal(_)) {
                inner.visit_stmt(stmt);
            }
        }
        if !inner.valid {
            return None;
        }
    }
    if !outer.valid {
        return None;
    }
    let mut edit = FunctionEdit::new(definition);
    let mut pass = Rewrite(cells);
    edit.body = Some(
        edit.builder
            .map_list(definition.body(), |b, s| b.rewrite_node(s, &mut pass)),
    );
    Some(edit.finish())
}

struct Rewrite(HashMap<String, TextRange>);

fn storage_name(
    b: &mut ast::Builder,
    n: ast::ExprName<'_>,
    ctx: ast::ExprContext,
) -> syntax::ExprId {
    // A source identifier cannot collide with the generated binding.
    syntax::name(b, n.range(), &format!("@cell:{}", n.id()), ctx)
}

impl ast::Rewriter for Rewrite {
    fn replace_stmt(
        &mut self,
        b: &mut ast::Builder,
        stmt: ast::Stmt<'_>,
    ) -> Option<syntax::StmtId> {
        match stmt.classify() {
            ast::StmtKind::Nonlocal(n) => {
                Some(b.add(ast::build::StmtPass { range: n.range() }).into())
            }
            ast::StmtKind::Assign(a)
                if let Some([target]) = a.targets().as_array()
                    && let Some(n) = target.as_name_expr()
                    && self.0.get(n.id()) == Some(&n.range()) =>
            {
                let target = storage_name(b, n, n.ctx());
                let item = b.copy_node(a.value());
                let elts = b.list([item]);
                let value = b
                    .add(ast::build::ExprList {
                        range: a.value().range(),
                        elts,
                        ctx: ast::ExprContext::Load,
                    })
                    .into();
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
        let n = expr.as_name_expr()?;
        self.0.get(n.id())?;
        let value = storage_name(b, n, ast::ExprContext::Load);
        Some(closed_calls::project(b, value, n.range(), 0, n.ctx()))
    }
}
