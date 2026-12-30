//! Direct consumers can suspend and resume a source-defined, annotated producer.
//! Requiring statement yields outside handlers makes the close edge an ordinary
//! early return: no producer can catch GeneratorExit or yield during cleanup.

use super::*;
use ruff_python_ast::visitor::{Visitor, walk_expr, walk_stmt};
use std::result::Result;

#[derive(Default)]
struct Yields {
    found: bool,
    protected: bool,
    unsupported: bool,
}

impl<'a> Visitor<'a> for Yields {
    fn visit_stmt(&mut self, stmt: &'a ast::Stmt) {
        match stmt {
            ast::Stmt::ClassDef(_) | ast::Stmt::FunctionDef(_) => {}
            ast::Stmt::Expr(expr) if expr.value.is_yield_expr() => {
                self.found = true;
                let yielded = expr.value.as_yield_expr().unwrap();
                if let Some(value) = &yielded.value {
                    self.unsupported |= self.protected;
                    self.visit_expr(value);
                } else {
                    self.unsupported = true;
                }
            }
            ast::Stmt::Try(_) | ast::Stmt::With(_) => {
                // Early close is a return. No handler can inspect GeneratorExit,
                // swallow it, or suspend again while a consumer is unwinding.
                let old = self.protected;
                self.protected = true;
                walk_stmt(self, stmt);
                self.protected = old;
            }
            _ => walk_stmt(self, stmt),
        }
    }
    fn visit_expr(&mut self, expr: &'a ast::Expr) {
        match expr {
            ast::Expr::Yield(_) | ast::Expr::YieldFrom(_) => self.unsupported = true,
            ast::Expr::Lambda(_) => {}
            _ => walk_expr(self, expr),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Item {
    Pending,
    Known(Type),
}

pub(super) fn item_type(
    function: &ast::StmtFunctionDef,
    graph: &SourceGraph,
    module: usize,
    classes: &ClassInfo,
    types: &Types,
) -> Result<Option<Item>, String> {
    let result = match function.returns.as_deref() {
        Some(ast::Expr::Subscript(result))
            if graph.resolve(module, &result.value)
                == Some(Binding::Intrinsic(Intrinsic::Iterator)) =>
        {
            Some(result)
        }
        None if function.decorator_list.is_empty()
            && !function.is_async
            && graph.session.is_generator_definition(module, function) =>
        {
            None
        }
        _ => return Ok(None),
    };
    let mut yields = Yields::default();
    yields.visit_body(&function.body);
    if yields.unsupported
        || (yields.found && (function.is_async || !function.decorator_list.is_empty()))
    {
        return Err(graph.modules[module].error(
            function,
            "a generator requires standalone yield statements with values outside try and with",
        ));
    }
    // An Iterator annotation can also describe an ordinary function.
    if !yields.found {
        return Ok(None);
    }
    let Some(result) = result else {
        return Ok(Some(Item::Pending));
    };
    let element = annotation(&result.slice, graph, module, classes.declarations, types)?;
    if types.may_own_file(element, &classes.fields, true) {
        return Err(graph.modules[module].error(
            &*result.slice,
            "a yielded element cannot own a finalizable resource",
        ));
    }
    Ok(Some(Item::Known(element)))
}

/// Only row-local scalar expressions are moved into the consumer. In particular
/// calls into user code still run with the producer's own suspended call stack.
fn projection(checker: &Checker<'_>, row: &[&str], expr: &ast::Expr) -> bool {
    let local = |value: &ast::Expr| projection(checker, row, value);
    match expr {
        ast::Expr::Name(name) => row.contains(&name.id.as_str()),
        ast::Expr::NumberLiteral(_)
        | ast::Expr::StringLiteral(_)
        | ast::Expr::BooleanLiteral(_) => true,
        ast::Expr::UnaryOp(op) => local(&op.operand),
        ast::Expr::BinOp(op) => local(&op.left) && local(&op.right),
        ast::Expr::Compare(test) => test.operands.iter().all(local),
        ast::Expr::BoolOp(op) => op.values.iter().all(local),
        ast::Expr::Call(call) if call.arguments.keywords.is_empty() => {
            let scalar = match &*call.func {
                ast::Expr::Name(name) => {
                    matches!(name.id.as_str(), "int" | "len")
                        && !row.contains(&name.id.as_str())
                        && checker.unshadowed_builtin(&call.func, name.id.as_str())
                }
                ast::Expr::Attribute(method) => {
                    matches!(
                        method.attr.as_str(),
                        "strip" | "rstrip" | "lstrip" | "startswith" | "endswith"
                    ) && local(&method.value)
                }
                _ => false,
            };
            scalar && call.arguments.args.iter().all(local)
        }
        _ => false,
    }
}

/// Recognize a single file clause without a prologue or loop-carried state.
fn file_expression(
    producer: &Checker<'_>,
    param: &str,
    loop_: &ast::StmtFor,
) -> Option<ast::ExprGenerator> {
    if !loop_.orelse.is_empty() || loop_.is_async {
        return None;
    }
    let row = match (&*loop_.iter, &*loop_.target) {
        (ast::Expr::Name(source), ast::Expr::Name(item)) if source.id.as_str() == param => {
            vec![item.id.as_str()]
        }
        (ast::Expr::Call(call), ast::Expr::Tuple(target))
            if producer.unshadowed_builtin(&call.func, "enumerate")
                && call.arguments.keywords.is_empty()
                && matches!(call.arguments.args.as_ref(), [ast::Expr::Name(source)] if source.id.as_str() == param) =>
        {
            let [ast::Expr::Name(index), ast::Expr::Name(item)] = target.elts.as_slice() else {
                return None;
            };
            vec![index.id.as_str(), item.id.as_str()]
        }
        _ => return None,
    };
    if row.contains(&param) || row.contains(&"enumerate") {
        return None;
    }
    let mut body = loop_.body.as_slice();
    let mut ifs = Vec::new();
    while let [ast::Stmt::If(guard)] = body {
        if !guard.elif_else_clauses.is_empty() || !projection(producer, &row, &guard.test) {
            return None;
        }
        ifs.push(*guard.test.clone());
        body = &guard.body;
    }
    let [ast::Stmt::Expr(tail)] = body else {
        return None;
    };
    let value = tail.value.as_yield_expr()?.value.as_ref()?;
    if !projection(producer, &row, value) {
        return None;
    }
    Some(ast::ExprGenerator {
        node_index: ast::AtomicNodeIndex::NONE,
        range: loop_.range,
        elt: value.clone(),
        generators: vec![ast::Comprehension {
            node_index: ast::AtomicNodeIndex::NONE,
            range: loop_.range,
            iter: *loop_.iter.clone(),
            target: *loop_.target.clone(),
            ifs,
            is_async: false,
        }],
        parenthesized: true,
    })
}

impl Checker<'_> {
    pub(super) fn generator_signature(
        &self,
        binding: Option<Binding>,
    ) -> Option<(Signature, Item)> {
        let Binding::Definition(id) = binding? else {
            return None;
        };
        let signature = self.functions.get(&id)?;
        let element = *self.classes.producer_items.get(&signature.id)?;
        Some((signature.clone(), element))
    }

    /// Use the generator-expression pull loop for stateless file transforms.
    /// A private checker keeps producer names, builtin lookup and source sites
    /// independent of the caller. The ordinary producer body is still checked.
    pub(super) fn file_producer(
        &mut self,
        binding: Option<Binding>,
        signature: &Signature,
        element: Type,
        frame: &Expr,
    ) -> Option<pipelines::Prepared> {
        let Binding::Definition(id) = binding? else {
            return None;
        };
        let [param] = signature.params.as_slice() else {
            return None;
        };
        if self.graph.plain_native || !matches!(param.ty, Type::TextIO | Type::StringIO) {
            return None;
        }
        let ExprKind::Builtin(Builtin::Process(ir::ProcessOperation::ContextNew { .. }, _), args) =
            &frame.kind
        else {
            return None;
        };
        let ExprKind::Tuple(args) = &args.first()?.kind else {
            return None;
        };
        let [file] = args.as_slice() else { return None };
        let function =
            self.graph.modules[id.module].parsed.suite()[id.statement].as_function_def_stmt()?;
        let [ast::Stmt::For(loop_)] = self.function_statements(function) else {
            return None;
        };
        let mut producer = Checker::new(
            self.graph,
            id.module,
            self.functions,
            self.classes,
            self.types,
            self.helpers,
            self.globals,
        );
        producer.frame = LexicalFrame::Named(function.name.id.clone());
        producer.locals.clone_from(&self.locals);
        producer
            .bind_function_signature(function, signature, |_| {})
            .ok()?;
        let capture = *producer.names.get(&param.name)?;
        let generator = file_expression(&producer, &param.name, loop_)?;
        let mut pull = producer
            .generator_input(&generator, Some(element), None, None)
            .ok()?;
        // Capture arguments now but defer even iter(file) until first pull.
        // For example zip([], producer(closed_file)) must never check closure.
        let first = producer.hidden(Type::Bool);
        let mut begin = std::mem::take(&mut pull.evaluate);
        begin.extend([
            Statement::Clear(capture),
            Statement::Assign(first, Expr::boolean(false)),
        ]);
        pull.evaluate.extend([
            Statement::Assign(capture, file.clone()),
            Statement::Assign(first, Expr::boolean(true)),
        ]);
        pull.next
            .insert(0, Statement::If(producer.local(first), begin, Vec::new()));
        pull.clear.extend([capture, first]);
        self.locals = producer.locals;
        Some(pull)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fused_file_producer_needs_no_context_but_callbacks_keep_theirs() {
        for (projection, plain, context) in [
            ("len(line)", false, false),
            ("len(line)", true, true),
            ("measure(line)", false, true),
        ] {
            let source = format!(
                "from typing import Iterator, TextIO
def measure(text: str) -> int:
    return len(text)
def sizes(rows: TextIO) -> Iterator[int]:
    for i, line in enumerate(rows):
        if i % 4 == 1:
            yield {projection}
def count(rows: TextIO) -> int:
    return sum(sizes(rows))
with open('input', encoding='utf-8') as file:
    print(count(file))
"
            );
            let mut graph = SourceGraph::single(&source).unwrap();
            graph.plain_native = plain;
            let module = crate::frontend::lower(&graph).unwrap();
            assert_eq!(
                module
                    .functions
                    .iter()
                    .any(|f| f.locals.contains(&Type::GeneratorContext)),
                context,
                "{source}"
            );
        }
    }
}
