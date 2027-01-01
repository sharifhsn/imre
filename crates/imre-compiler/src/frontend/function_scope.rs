//! Free names in expressions, including nested comprehensions and lambda defaults.
use ast::visitor::{self, Visitor};
use ruff_python_ast as ast;
use std::collections::BTreeSet;

pub(super) fn expression_reads(expression: ast::Expr<'_>) -> BTreeSet<String> {
    expression_bindings(expression).0
}

pub(super) fn expression_bindings(
    expression: ast::Expr<'_>,
) -> (BTreeSet<String>, BTreeSet<String>) {
    #[derive(Default)]
    struct Names {
        reads: BTreeSet<String>,
        stores: BTreeSet<String>,
    }
    impl<'a> Visitor<'a> for Names {
        fn visit_expr(&mut self, expr: ast::Expr<'a>) {
            match expr.classify() {
                ast::ExprKind::Name(n) if n.ctx() == ast::ExprContext::Load => {
                    self.reads.insert(n.id().to_string());
                }
                ast::ExprKind::Named(n) => {
                    if let ast::ExprKind::Name(target) = n.target().classify() {
                        self.stores.insert(target.id().to_string());
                    }
                    self.visit_expr(n.value());
                }
                ast::ExprKind::Lambda(f) => {
                    imre_ast::visit_lambda_defaults(self, f);
                    let mut child = Self::default();
                    child.visit_expr(f.body());
                    if let Some(params) = &f.parameters() {
                        child
                            .stores
                            .extend(params.iter().map(|arg| arg.name().to_string()));
                    }
                    self.reads
                        .extend(child.reads.difference(&child.stores).cloned());
                }
                expr if let Some(plan) = imre_ast::comprehension::Plan::from_expr(expr.view()) => {
                    self.visit_expr(plan.outer);
                    let mut child = Self::default();
                    let targets: BTreeSet<String> =
                        plan.scope_bindings(|item| child.visit_expr(item));
                    self.stores.append(&mut child.stores);
                    self.reads.extend(child.reads.difference(&targets).cloned());
                }
                _ => visitor::walk_expr(self, expr.classify()),
            }
        }
    }
    let mut names = Names::default();
    names.visit_expr(expression);
    (names.reads, names.stores)
}

/// A scalar in the entry suite can use a builtin function's name when that
/// name never participates in call dispatch or a separate lexical scope.
/// Check the whole script before allowing the first unconditional binding.
/// A function body may run before or after that binding regardless of its
/// textual position, so it cannot use this local-slot shortcut.
pub(super) fn script_value_only(body: ast::Suite<'_>, name: &str) -> bool {
    struct Uses<'a> {
        name: &'a str,
        nested: bool,
        valid: bool,
    }
    impl<'a> Visitor<'a> for Uses<'_> {
        fn visit_stmt(&mut self, stmt: ast::Stmt<'a>) {
            if self.valid {
                let nested = self.nested;
                self.nested |= matches!(
                    stmt.classify(),
                    ast::StmtKind::FunctionDef(_) | ast::StmtKind::ClassDef(_)
                );
                visitor::walk_stmt(self, stmt.classify());
                self.nested = nested;
            }
        }

        fn visit_expr(&mut self, expr: ast::Expr<'a>) {
            if !self.valid {
                return;
            }
            if let ast::ExprKind::Name(n) = expr.classify() {
                self.valid = !self.nested || n.id() != self.name;
                return;
            }
            if let ast::ExprKind::Call(call) = expr.classify()
                && let ast::ExprKind::Name(n) = call.func().classify()
                && n.id() == self.name
            {
                self.valid = false;
                return;
            }
            let nested = self.nested;
            self.nested |= matches!(expr.classify(), ast::ExprKind::Lambda(_))
                || imre_ast::comprehension::Plan::from_expr(expr).is_some();
            visitor::walk_expr(self, expr.classify());
            self.nested = nested;
        }
    }
    let mut uses = Uses {
        name,
        nested: false,
        valid: true,
    };
    uses.visit_body(body);
    uses.valid
}

#[cfg(test)]
mod tests {
    use crate::{CompileOptions, compile};

    #[test]
    fn scalar_script_values_may_shadow_builtin_functions() {
        for name in ["sum", "min", "max"] {
            let body = format!("{name} = 0\nfor k in range(7):\n    {name} += k\nprint({name})\n");
            let options = CompileOptions::default();
            compile(&body, &options).unwrap();
            assert!(compile(&format!("{body}{name}([1])\n"), &options).is_err());
            assert!(
                compile(
                    &format!("{body}def f() -> int:\n    return {name}([1])\nprint(f())\n"),
                    &options
                )
                .is_err()
            );
        }
    }
}
