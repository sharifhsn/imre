//! Shared lexical cells for synchronous, directly called local functions.
//!
//! Box a dominated scalar binding once. The private one-element native
//! list supplies a mutable, refcounted word already understood by alias,
//! effect and lifetime analysis. Every source access goes through index
//! zero. In particular a failed call must leave earlier writes visible.
//! No Python operand can obtain the owner or change its length.

use super::*;
use ruff_python_ast::visitor::{
    Visitor,
    transformer::{self, Transformer},
    walk_except_handler, walk_expr, walk_stmt,
};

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
    fn visit_stmt(&mut self, stmt: &'ast ast::Stmt) {
        match stmt {
            ast::Stmt::Assign(a)
                if let [ast::Expr::Name(target)] = a.targets.as_slice()
                    && self.writable.contains_key(target.id.as_str()) =>
            {
                self.stores.insert(target.range());
            }
            // Only direct children and direct declarations are handled by
            // the outer pass. Imports and match targets can bind identifiers
            // without a corresponding ExprName store.
            ast::Stmt::FunctionDef(_)
            | ast::Stmt::ClassDef(_)
            | ast::Stmt::Import(_)
            | ast::Stmt::ImportFrom(_)
            | ast::Stmt::Match(_)
            | ast::Stmt::Global(_)
            | ast::Stmt::Nonlocal(_)
            | ast::Stmt::TypeAlias(_) => {
                self.valid = false;
                return;
            }
            _ => {}
        }
        walk_stmt(self, stmt)
    }

    fn visit_except_handler(&mut self, handler: &'ast ast::ExceptHandler) {
        let ast::ExceptHandler::ExceptHandler(h) = handler;
        if h.name
            .as_ref()
            .is_some_and(|name| self.cells.contains_key(name.as_str()))
        {
            self.valid = false;
        }
        walk_except_handler(self, handler)
    }

    fn visit_expr(&mut self, e: &'ast ast::Expr) {
        match e {
            ast::Expr::Name(n) => {
                if matches!(
                    n.id.as_str(),
                    "locals" | "globals" | "vars" | "dir" | "eval" | "exec"
                ) {
                    self.valid = false;
                }
                if let Some(start) = self.cells.get(n.id.as_str()) {
                    // A syntactic read or store before a declaration is
                    // illegal, including when that path is unreachable.
                    self.valid &= self
                        .writable
                        .get(n.id.as_str())
                        .is_none_or(|decl| n.start() >= decl.start());
                    self.valid &= n.start() >= start.start()
                        && (n.ctx == ast::ExprContext::Load
                            || n.ctx == ast::ExprContext::Store && self.stores.remove(&n.range()));
                }
            }
            ast::Expr::Attribute(a)
                if matches!(
                    a.attr.as_str(),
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
            ast::Expr::Lambda(_)
            | ast::Expr::Generator(_)
            | ast::Expr::Yield(_)
            | ast::Expr::YieldFrom(_)
            | ast::Expr::Await(_) => {
                self.valid = false;
                return;
            }
            _ => {}
        }
        walk_expr(self, e)
    }
}

fn declarations(suite: &[ast::Stmt]) -> HashMap<String, TextRange> {
    suite
        .iter()
        .filter_map(|s| {
            if let ast::Stmt::Nonlocal(n) = s {
                Some(&n.names)
            } else {
                None
            }
        })
        .flatten()
        .map(|name| (name.to_string(), name.range()))
        .collect()
}

fn shadowed(f: &ast::StmtFunctionDef, names: &HashSet<String>) -> bool {
    closed_calls::parameters(&f.parameters).any(|p| names.contains(p.name.as_str()))
}

pub(super) fn prepare(definition: &ast::StmtFunctionDef) -> Option<ast::StmtFunctionDef> {
    let body = &definition.body;
    let names: HashSet<_> = body
        .iter()
        .filter_map(ast::Stmt::as_function_def_stmt)
        .flat_map(|child| declarations(&child.body).into_keys())
        .collect();
    if names.is_empty() || definition.is_async || shadowed(definition, &names) {
        return None;
    }

    // Each cell is born at an unconditional, non-recursive binding. Other
    // initializers and unbound reads require an explicit empty-cell state.
    let mut cells = HashMap::new();
    for s in body {
        if let ast::Stmt::Assign(init) = s
            && let [ast::Expr::Name(n)] = init.targets.as_slice()
            && names.contains(n.id.as_str())
            && matches!(
                init.value.as_ref(),
                ast::Expr::BooleanLiteral(_)
                    | ast::Expr::StringLiteral(_)
                    | ast::Expr::BytesLiteral(_)
                    | ast::Expr::NumberLiteral(ast::ExprNumberLiteral {
                        value: ast::Number::Int(_),
                        ..
                    })
            )
        {
            cells.entry(n.id.to_string()).or_insert(n.range());
        }
    }
    if cells.len() != names.len() {
        return None;
    }
    let mut outer = Scope::new(&cells, &cells);
    for s in body {
        let ast::Stmt::FunctionDef(f) = s else {
            outer.visit_stmt(s);
            continue;
        };
        if f.is_async
            || f.type_params.is_some()
            || !f.decorator_list.is_empty()
            || names.contains(f.name.as_str())
            || shadowed(f, &names)
            || f.parameters
                .iter_non_variadic_params()
                .any(|p| p.default.is_some())
            || local_functions::reads_function_value(
                body,
                |e| matches!(e,ast::Expr::Name(n) if n.id==f.name.as_str()),
                None,
                |_| true,
            )
        {
            return None;
        }
        let observes_cell = |e: &ast::Expr| {
            ast::helpers::any_over_expr(
                e,
                |v| matches!(v,ast::Expr::Name(n) if names.contains(n.id.as_str())),
            )
        };
        if f.returns.as_deref().is_some_and(observes_cell)
            || closed_calls::parameters(&f.parameters)
                .any(|p| p.annotation().is_some_and(observes_cell))
        {
            return None;
        }
        let writable = declarations(&f.body);
        let mut inner = Scope::new(&cells, &writable);
        for stmt in &f.body {
            if !matches!(stmt, ast::Stmt::Nonlocal(_)) {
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
    let mut result = definition.clone();
    let rewrite = Rewrite(cells);
    for stmt in &mut result.body {
        rewrite.visit_stmt(stmt);
    }
    Some(result)
}

struct Rewrite(HashMap<String, TextRange>);

fn storage_name(n: &mut ast::ExprName) {
    // As with a synthesized keyword pack, a source identifier cannot collide.
    n.id = format!("@cell:{}", n.id).into();
}

impl Transformer for Rewrite {
    fn visit_stmt(&self, stmt: &mut ast::Stmt) {
        if let ast::Stmt::Nonlocal(n) = stmt {
            *stmt = ast::Stmt::Pass(ast::StmtPass {
                range: n.range(),
                node_index: ast::AtomicNodeIndex::NONE,
            });
            return;
        }
        if let ast::Stmt::Assign(a) = stmt
            && let [ast::Expr::Name(n)] = a.targets.as_mut_slice()
            && self.0.get(n.id.as_str()) == Some(&n.range())
        {
            storage_name(n);
            let value = (*a.value).clone();
            *a.value = ast::Expr::List(ast::ExprList {
                node_index: ast::AtomicNodeIndex::NONE,
                range: value.range(),
                elts: vec![value],
                ctx: ast::ExprContext::Load,
            });
            return;
        }
        transformer::walk_stmt(self, stmt)
    }

    fn visit_expr(&self, expr: &mut ast::Expr) {
        if let ast::Expr::Name(n) = expr
            && self.0.contains_key(n.id.as_str())
        {
            let ctx = n.ctx;
            storage_name(n);
            n.ctx = ast::ExprContext::Load;
            let ast::Expr::Subscript(mut access) = closed_calls::project(expr.clone(), 0) else {
                unreachable!()
            };
            access.ctx = ctx;
            *expr = ast::Expr::Subscript(access);
            return;
        }
        transformer::walk_expr(self, expr)
    }
}
