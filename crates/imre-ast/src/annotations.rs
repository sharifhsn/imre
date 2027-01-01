//! Source spelling of annotation expressions.
use ruff_python_ast as ast;
use ruff_python_codegen::{Generator, Mode};

/// Annotation providers publish this positional-only argument as `format`.
/// Type-parameter and alias evaluators publish their separate `.format` argument verbatim.
pub const FORMAT_PARAMETER: &str = ".__annotate__.format";

/// A postponed-annotation dictionary is initialized if the suite contains an
/// annotated assignment, even on an unreachable or non-name target.
pub fn has_variable_annotation(body: ast::Suite<'_>) -> bool {
    use ast::statement_visitor::{StatementVisitor, walk_stmt};
    struct Finder(bool);
    impl<'a> StatementVisitor<'a> for Finder {
        fn visit_stmt(&mut self, stmt: ast::Stmt<'a>) {
            match stmt.classify() {
                ast::StmtKind::AnnAssign(_) => self.0 = true,
                ast::StmtKind::ClassDef(_) | ast::StmtKind::FunctionDef(_) => {}
                _ if !self.0 => walk_stmt(self, stmt.classify()),
                _ => {}
            }
        }
    }
    let mut finder = Finder(false);
    finder.visit_body(body);
    finder.0
}

/// Return the expression spelling used in Python annotation dictionaries.
pub fn spelling(annotation: ast::Expr<'_>) -> String {
    fn items(items: ast::NodeList<'_, ast::kind::Expr>) -> String {
        items.iter().map(spelling).collect::<Vec<_>>().join(", ")
    }
    match annotation.classify() {
        ast::ExprKind::Subscript(s) => {
            let slice = match s.slice().classify() {
                ast::ExprKind::Tuple(t) if !t.elts().is_empty() => {
                    let mut args = items(t.elts());
                    if t.elts().len() == 1 {
                        args.push(',');
                    }
                    args
                }
                _ => spelling(s.slice()),
            };
            let mut base = spelling(s.value());
            if matches!(s.value().classify(), ast::ExprKind::BinOp(_)) {
                base = format!("({base})");
            }
            return format!("{base}[{slice}]");
        }
        ast::ExprKind::List(l) => return format!("[{}]", items(l.elts())),
        ast::ExprKind::Tuple(t) => {
            return format!(
                "({}{})",
                items(t.elts()),
                if t.elts().len() == 1 { "," } else { "" }
            );
        }
        ast::ExprKind::BinOp(b) if b.op() == ast::Operator::BitOr && symbolic(annotation) => {
            let mut right = spelling(b.right());
            if matches!(b.right().classify(), ast::ExprKind::BinOp(_)) {
                right = format!("({right})");
            }
            return format!("{} | {right}", spelling(b.left()));
        }
        _ => {}
    }
    Generator::new(&Default::default(), Default::default())
        .with_mode(Mode::AstUnparse)
        .expr(annotation)
}

// The STRING protocol evaluates expressions in a symbolic namespace. Only
// forms whose spelling survives that evaluation can use the AST unparser.
pub fn symbolic(value: ast::Expr<'_>) -> bool {
    match value.classify() {
        ast::ExprKind::Name(_)
        | ast::ExprKind::StringLiteral(_)
        | ast::ExprKind::NoneLiteral(_)
        | ast::ExprKind::BooleanLiteral(_)
        | ast::ExprKind::NumberLiteral(_)
        | ast::ExprKind::EllipsisLiteral(_) => true,
        ast::ExprKind::Attribute(a) => symbolic(a.value()),
        ast::ExprKind::Subscript(s) => symbolic(s.value()) && symbolic(s.slice()),
        ast::ExprKind::Tuple(t) => t.elts().iter().all(symbolic),
        ast::ExprKind::List(l) => l.elts().iter().all(symbolic),
        ast::ExprKind::BinOp(b) if b.op() == ast::Operator::BitOr => {
            symbolic(b.left())
                && symbolic(b.right())
                && (matches!(
                    b.left().classify(),
                    ast::ExprKind::Name(_)
                        | ast::ExprKind::Subscript(_)
                        | ast::ExprKind::Attribute(_)
                        | ast::ExprKind::BinOp(_)
                ) || matches!(
                    b.right().classify(),
                    ast::ExprKind::Name(_)
                        | ast::ExprKind::Subscript(_)
                        | ast::ExprKind::Attribute(_)
                ))
        }
        _ => false,
    }
}
