//! A source-defined, annotated producer runs on its own resumable native frame.
//! Calling it captures the arguments; each pull resumes the frame until its next
//! yield statement. Closing an unfinished frame resumes it once more with every
//! yield acting as an early return, so enclosing `finally` suites and scope
//! cleanups run exactly as they do for a written return.
//!
//! That close edge is not a raised GeneratorExit: a producer may not catch
//! BaseException or GeneratorExit around a yield, and `send`/`throw` have no
//! native lowering.

use super::*;
use ruff_python_ast::visitor::transformer::{self, Transformer};
use ruff_python_ast::visitor::{Visitor, walk_expr, walk_stmt};
use std::cell::Cell;
use std::result::Result;

const GENERATOR: Intrinsic = Intrinsic::NominalClass("collections.abc.Generator");

/// Finds a yield outside statement position, or a yield that a broad handler would observe closing.
#[derive(Default)]
struct Shape {
    yields: bool,
    /// A yield whose value is used, such as `received = yield item`.
    expression: Option<TextRange>,
    /// A yield protected by a handler that would catch the close signal.
    observed_close: Option<TextRange>,
    broad_handlers: usize,
}

fn catches_close(handler: &ast::ExceptHandlerExceptHandler) -> bool {
    fn broad(expr: &ast::Expr) -> bool {
        match expr {
            ast::Expr::Name(name) => matches!(name.id.as_str(), "BaseException" | "GeneratorExit"),
            ast::Expr::Tuple(tuple) => tuple.elts.iter().any(broad),
            ast::Expr::Attribute(attribute) => {
                matches!(attribute.attr.as_str(), "BaseException" | "GeneratorExit")
            }
            // An unknown expression may name either class.
            _ => true,
        }
    }
    handler.type_.as_deref().is_none_or(broad)
}

impl<'a> Visitor<'a> for Shape {
    fn visit_stmt(&mut self, stmt: &'a ast::Stmt) {
        match stmt {
            ast::Stmt::ClassDef(_) | ast::Stmt::FunctionDef(_) => {}
            ast::Stmt::Expr(statement)
                if matches!(
                    &*statement.value,
                    ast::Expr::Yield(_) | ast::Expr::YieldFrom(_)
                ) =>
            {
                self.yields = true;
                if self.broad_handlers != 0 {
                    self.observed_close.get_or_insert(statement.range());
                }
                match &*statement.value {
                    ast::Expr::Yield(yielded) => {
                        if let Some(value) = &yielded.value {
                            self.visit_expr(value);
                        }
                    }
                    ast::Expr::YieldFrom(yielded) => self.visit_expr(&yielded.value),
                    _ => unreachable!(),
                }
            }
            ast::Stmt::Try(protected) => {
                let broad = protected.handlers.iter().any(|handler| {
                    let ast::ExceptHandler::ExceptHandler(handler) = handler;
                    catches_close(handler)
                });
                self.broad_handlers += usize::from(broad);
                self.visit_body(&protected.body);
                self.broad_handlers -= usize::from(broad);
                for handler in &protected.handlers {
                    self.visit_except_handler(handler);
                }
                self.visit_body(&protected.orelse);
                self.visit_body(&protected.finalbody);
            }
            _ => walk_stmt(self, stmt),
        }
    }
    fn visit_expr(&mut self, expr: &'a ast::Expr) {
        match expr {
            ast::Expr::Yield(_) | ast::Expr::YieldFrom(_) => {
                self.yields = true;
                self.expression.get_or_insert(expr.range());
            }
            ast::Expr::Lambda(_) => {}
            _ => walk_expr(self, expr),
        }
    }
}

/// The annotation of the yielded item in `Iterator[T]`, `Iterable[T]` or `Generator[T, S, R]`.
fn item_annotation<'a>(
    returns: Option<&'a ast::Expr>,
    graph: &SourceGraph,
    module: usize,
) -> Option<&'a ast::Expr> {
    let ast::Expr::Subscript(result) = returns? else {
        return None;
    };
    match graph.resolve(module, &result.value)? {
        Binding::Intrinsic(Intrinsic::Iterator | Intrinsic::Iterable) => Some(&result.slice),
        Binding::Intrinsic(GENERATOR) => Some(match &*result.slice {
            ast::Expr::Tuple(arguments) => arguments.elts.first()?,
            item => item,
        }),
        _ => None,
    }
}

/// A yield whose value is used cannot be lowered to a statement-level suspension.
pub(super) fn yield_expression(body: &[ast::Stmt]) -> Option<TextRange> {
    let mut shape = Shape::default();
    shape.visit_body(body);
    shape.expression
}

/// The yielded element of an annotated generator function, or None for an ordinary function.
/// A context manager receives real exceptions at its yield, so it may catch any of them.
pub(super) fn item_type(
    function: &ast::StmtFunctionDef,
    graph: &SourceGraph,
    module: usize,
    classes: &ClassInfo,
    types: &Types,
    owner: Option<usize>,
    context: bool,
) -> Result<Option<Type>, Diagnostic> {
    let Some(item) = item_annotation(function.returns.as_deref(), graph, module) else {
        return Ok(None);
    };
    let mut shape = Shape::default();
    shape.visit_body(&function.body);
    // An Iterator annotation can also describe an ordinary function.
    if !shape.yields || function.is_async {
        return Ok(None);
    }
    let source = &graph.modules[module];
    if let Some(range) = shape.expression {
        return Err(source.diagnostic(
            &range,
            "a native generator yields only in statement position; send() is unsupported",
        ));
    }
    if let Some(range) = shape.observed_close
        && !context
    {
        return Err(source.diagnostic(
            &range,
            "a native generator cannot yield inside a handler for BaseException or GeneratorExit",
        ));
    }
    let element = annotation_in_class(item, graph, module, classes.declarations, types, owner)
        .map_err(|report| report.in_module(graph, module))?;
    if types.may_own_file(element, &classes.fields, true) {
        return Err(source.diagnostic(item, "a yielded element cannot own a finalizable resource"));
    }
    Ok(Some(element))
}

struct Delegations(Cell<usize>);

impl Transformer for Delegations {
    fn visit_stmt(&self, stmt: &mut ast::Stmt) {
        match stmt {
            ast::Stmt::ClassDef(_) | ast::Stmt::FunctionDef(_) => return,
            ast::Stmt::Expr(statement) if statement.value.is_yield_from_expr() => {}
            _ => return transformer::walk_stmt(self, stmt),
        }
        let ast::Stmt::Expr(statement) = stmt else {
            unreachable!()
        };
        let range = statement.range;
        let ast::Expr::YieldFrom(delegation) = std::mem::replace(
            &mut *statement.value,
            ast::Expr::NoneLiteral(ast::ExprNoneLiteral {
                range,
                node_index: ast::AtomicNodeIndex::NONE,
            }),
        ) else {
            unreachable!()
        };
        let index = self.0.get();
        self.0.set(index + 1);
        let name = |ctx| {
            ast::Expr::Name(ast::ExprName {
                range,
                node_index: ast::AtomicNodeIndex::NONE,
                id: format!("_imre_delegated_{index}").as_str().into(),
                ctx,
            })
        };
        let item = ast::Stmt::Expr(ast::StmtExpr {
            range,
            node_index: ast::AtomicNodeIndex::NONE,
            value: Box::new(ast::Expr::Yield(ast::ExprYield {
                range,
                node_index: ast::AtomicNodeIndex::NONE,
                value: Some(Box::new(name(ast::ExprContext::Load))),
            })),
        });
        *stmt = ast::Stmt::For(ast::StmtFor {
            range,
            node_index: ast::AtomicNodeIndex::NONE,
            is_async: false,
            target: Box::new(name(ast::ExprContext::Store)),
            iter: delegation.value,
            body: [item].into_iter().collect(),
            orelse: Default::default(),
        });
    }

    fn visit_expr(&self, _: &mut ast::Expr) {}
}

/// `yield from source` pulls each item of its source and yields it unchanged.
/// A native producer has no send or throw to forward, and discards the result.
pub(super) fn expand_delegations(function: &mut ast::StmtFunctionDef) {
    let delegations = Delegations(Cell::new(0));
    for stmt in &mut function.body {
        delegations.visit_stmt(stmt);
    }
}

impl Checker<'_> {
    pub(super) fn generator_signature(
        &self,
        binding: Option<Binding>,
    ) -> Option<(Signature, Type)> {
        let Binding::Definition(id) = binding? else {
            return None;
        };
        let signature = self.functions.get(&id)?;
        let element = *self.classes.producer_items.get(&signature.id)?;
        Some((signature.clone(), element))
    }
}
