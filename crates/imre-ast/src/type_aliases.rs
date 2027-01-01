//! Expression restrictions in annotation scopes used by type aliases and generic classes.
use std::collections::HashSet;

use ruff_python_ast::visitor::{self, Visitor};
use ruff_python_ast::{self as ast, Expr, Stmt};
use ruff_text_size::{Ranged, TextRange};

use crate::comprehension::{Output, Plan};

type Error<'a> = (Expr<'a>, &'static str);

/// Validate annotation scopes before execution, including nested and untaken declarations.
pub fn annotation_scope_error(body: ruff_python_ast::Suite<'_>) -> Option<(TextRange, String)> {
    #[derive(Default)]
    struct Module(Option<(TextRange, String)>);
    impl<'a> Visitor<'a> for Module {
        fn visit_stmt(&mut self, stmt: Stmt<'a>) {
            if self.0.is_some() {
                return;
            }
            let params = match stmt.classify() {
                ruff_python_ast::StmtKind::TypeAlias(alias) => alias.type_params(),
                ruff_python_ast::StmtKind::ClassDef(class) => class.type_params(),
                _ => None,
            };
            if let Some(params) = params {
                let mut names = HashSet::new();
                for param in params.iter() {
                    let name = param.name();
                    if !names.insert(name.as_str()) {
                        self.0 =
                            Some((param.range(), format!("duplicate type parameter '{name}'")));
                        return;
                    }
                }
            }
            let error = match stmt.classify() {
                ruff_python_ast::StmtKind::TypeAlias(alias) => {
                    let mut rhs = Rhs::default();
                    rhs.visit_expr(alias.value());
                    rhs.error
                }
                ruff_python_ast::StmtKind::ClassDef(class) if params.is_some() => {
                    class.arguments().and_then(generic_class_arguments_error)
                }
                _ => None,
            };
            if let Some((expr, reason)) = error {
                self.0 = Some((expr.range(), reason.to_owned()));
            } else {
                visitor::walk_stmt(self, stmt.classify());
            }
        }
        fn visit_expr(&mut self, _: Expr<'a>) {}
    }

    let mut module = Module::default();
    module.visit_body(body);
    module.0
}

/// Validate the base and keyword expressions executed in a generic class's parameter scope.
pub fn generic_class_arguments_error(arguments: ast::Arguments<'_>) -> Option<Error<'_>> {
    let mut rhs = Rhs {
        generic_class: true,
        ..Default::default()
    };
    rhs.visit_arguments(arguments);
    rhs.error
}

#[derive(Default)]
struct Rhs<'a> {
    generic_class: bool,
    error: Option<Error<'a>>,
    comprehension: Option<Expr<'a>>,
    in_iterable: bool,
}

impl<'a> Visitor<'a> for Rhs<'a> {
    fn visit_expr(&mut self, expr: Expr<'a>) {
        if self.error.is_some() {
            return;
        }
        let error = match expr.classify() {
            ruff_python_ast::ExprKind::Named(_) if self.comprehension.is_none() => (
                expr,
                if self.generic_class {
                    "named expression cannot be used within the definition of a generic"
                } else {
                    "named expression cannot be used within a type alias"
                },
            ),
            ruff_python_ast::ExprKind::Named(_) if self.in_iterable => (
                expr,
                "assignment expression cannot be used in a comprehension iterable expression",
            ),
            ruff_python_ast::ExprKind::Named(n) => (
                n.target(),
                if self.generic_class {
                    "assignment expression within a comprehension cannot be used within the definition of a generic"
                } else {
                    "assignment expression within a comprehension cannot be used in a type alias"
                },
            ),
            ruff_python_ast::ExprKind::Yield(_) | ruff_python_ast::ExprKind::YieldFrom(_) => (
                expr,
                match self.comprehension.map(Expr::classify) {
                    Some(ruff_python_ast::ExprKind::ListComp(_)) => {
                        "'yield' inside list comprehension"
                    }
                    Some(ruff_python_ast::ExprKind::SetComp(_)) => {
                        "'yield' inside set comprehension"
                    }
                    Some(ruff_python_ast::ExprKind::DictComp(_)) => {
                        "'yield' inside dict comprehension"
                    }
                    Some(_) => "'yield' inside generator expression",
                    None if self.generic_class => {
                        "yield expression cannot be used within the definition of a generic"
                    }
                    None => "yield expression cannot be used within a type alias",
                },
            ),
            ruff_python_ast::ExprKind::Await(_) if self.comprehension.is_none() => (
                expr,
                if self.generic_class {
                    "await expression cannot be used within the definition of a generic"
                } else {
                    "await expression cannot be used within a type alias"
                },
            ),
            ruff_python_ast::ExprKind::Lambda(lambda) => {
                // Defaults run in the enclosing scope. The lambda body has its own scope.
                if let Some(params) = lambda.parameters() {
                    self.visit_parameters(params);
                }
                return;
            }
            _ if let Some(plan) = Plan::from_expr(expr) => {
                return self.comprehension(expr, &plan);
            }
            // A missing key is the parser's invalid dictionary-unpack comprehension.
            ruff_python_ast::ExprKind::DictComp(_) => return,
            _ => {
                return stacker::maybe_grow(128 * 1024, 2 * 1024 * 1024, || {
                    visitor::walk_expr(self, expr.classify())
                });
            }
        };
        self.error = Some(error);
    }
}

impl<'a> Rhs<'a> {
    fn comprehension(&mut self, expr: Expr<'a>, plan: &Plan<'a>) {
        self.visit_expr(plan.outer);
        let mut child = Self {
            generic_class: self.generic_class,
            error: self.error,
            comprehension: Some(expr),
            in_iterable: self.in_iterable,
        };
        plan.visit_symbol_body(&mut child, Self::visit_expr, |scope, iterable| {
            scope.in_iterable = true;
            scope.visit_expr(iterable);
            scope.in_iterable = self.in_iterable;
        });
        self.error = child.error;
        if self.error.is_none()
            && self.comprehension.is_none()
            && !matches!(plan.output, Output::Generator(_))
            && plan.body_suspends()
        {
            self.error = Some((
                expr,
                "asynchronous comprehension outside of an asynchronous function",
            ));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locate_generic_base_errors_in_statement_order() {
        for (source, expected, offender) in [
            (
                "if False:\n class C[T](base([0 for t[(saved:=0)] in rows])): pass",
                "assignment expression within a comprehension cannot be used within the definition of a generic",
                "saved",
            ),
            (
                "class C[T](base([0 for t[await key()] in rows])): pass",
                "asynchronous comprehension outside of an asynchronous function",
                "[0 for t[await key()] in rows]",
            ),
            (
                "class C[T,T](base([0 for t[(saved:=0)] in rows])): pass",
                "duplicate type parameter 'T'",
                "T",
            ),
        ] {
            let parsed = ruff_python_parser::parse_module(source).unwrap();
            let (span, reason) = annotation_scope_error(parsed.syntax().body()).unwrap();
            assert_eq!(reason, expected);
            assert_eq!(&source[span], offender);
        }
    }

    #[test]
    fn parser_rejects_dictionary_unpack_before_symbol_validation() {
        for source in [
            "type T = {**x for x in rows}",
            "type T = {\n   **(saved := x) for x in rows}",
        ] {
            let parsed = ruff_python_parser::parse_module(source).unwrap();
            let (span, message) = crate::comprehension::dict_unpacking_error(&parsed).unwrap();
            assert_eq!(&source[span], "**");
            assert_eq!(
                message,
                "dict unpacking cannot be used in dict comprehension"
            );
        }
    }

    #[test]
    fn comprehension_targets_and_error_order_in_alias_scopes() {
        let walrus = "assignment expression within a comprehension cannot be used in a type alias";
        let eager = "asynchronous comprehension outside of an asynchronous function";
        for (expr, message, offender) in [
            (
                "[0 for t[await key()] in it]",
                eager,
                "[0 for t[await key()] in it]",
            ),
            ("[0 for t[(target := 0)] in it]", walrus, "target"),
            (
                "[0 async for t[await key()] in it if (predicate := 0)]",
                walrus,
                "predicate",
            ),
            (
                "[0 for x in it for t[(target := 0)] in (source := it)]",
                walrus,
                "target",
            ),
            ("{(key := 1): (value := 2) for x in it}", walrus, "value"),
            (
                "[[y async for y in x] for x in it]",
                eager,
                "[[y async for y in x] for x in it]",
            ),
        ] {
            let source = format!("if False:\n    type T = {expr}\n");
            let parsed = ruff_python_parser::parse_module(&source).unwrap();
            let (range, reason) = annotation_scope_error(parsed.syntax().body()).unwrap();
            assert_eq!(reason, message, "{expr}");
            assert_eq!(&source[range], offender, "{expr}");
        }
        for expr in [
            "[0 for t[0] in it]",
            "(0 for t[await key()] in it)",
            "(0 async for x in it)",
        ] {
            let parsed = ruff_python_parser::parse_module(&format!("type T = {expr}")).unwrap();
            assert!(
                annotation_scope_error(parsed.syntax().body()).is_none(),
                "{expr}"
            );
        }
    }
}
