//! Direct consumers can suspend and resume a source-defined, annotated producer.
//! Bare frames close with an early return. Inside a protected suite we
//! inject GeneratorExit so ordinary finally lowering runs the cleanup.
//! A producer cannot catch GeneratorExit or yield during cleanup.

use super::*;
use ruff_python_ast::visitor::{Visitor, walk_expr, walk_stmt};
use std::result::Result;

#[derive(Default)]
struct Yields {
    delegates: bool,
    found: bool,
    protected: bool,
    finalizing: bool,
    unsupported: bool,
}

impl<'a> Visitor<'a> for Yields {
    fn visit_stmt(&mut self, stmt: ast::Stmt<'a>) {
        match stmt.classify() {
            ast::StmtKind::ClassDef(_) | ast::StmtKind::FunctionDef(_) => {}
            ast::StmtKind::Expr(expr) if expr.value().is_yield_expr() => {
                self.found = true;
                let yielded = expr.value().as_yield_expr().unwrap();
                if let Some(value) = &yielded.value() {
                    self.unsupported |= self.protected;
                    self.visit_expr(*value);
                } else {
                    self.unsupported = true;
                }
            }
            ast::StmtKind::Expr(expr)
                if self.delegates
                    && let ast::ExprKind::YieldFrom(y) = expr.value().classify() =>
            {
                // Lowering proves that the delegate is a fresh frame or
                // an ordinary container with a newly acquired iterator.
                self.found = true;
                self.unsupported |= self.protected;
                self.visit_expr(y.value());
            }
            // No handler is active in a try body or its else suite. The
            // checker separately verifies that a close cannot be caught.
            ast::StmtKind::Try(block)
                if !block.handlers().iter().any(|handler| handler.is_star()) =>
            {
                let previous = std::mem::take(&mut self.found);
                self.visit_body(block.body());
                self.visit_body(block.orelse());
                let suspended = self.found;
                self.found |= previous;
                let old = self.protected;
                self.protected = true;
                for handler in block.handlers() {
                    self.visit_except_handler(handler);
                }
                let outer = self.finalizing;
                self.finalizing |= suspended;
                self.visit_body(block.finalbody());
                self.finalizing = outer;
                self.protected = old;
            }
            // Do not let a transfer out of cleanup swallow the close and
            // return to the yielding loop.
            ast::StmtKind::Break(_) | ast::StmtKind::Continue(_) if self.finalizing => {
                self.unsupported = true;
            }
            ast::StmtKind::Try(_) | ast::StmtKind::With(_) => {
                // A user __exit__ could suppress the close and resume yielding.
                let old = self.protected;
                self.protected = true;
                walk_stmt(self, stmt.classify());
                self.protected = old;
            }
            _ => walk_stmt(self, stmt.classify()),
        }
    }
    fn visit_expr(&mut self, expr: ast::Expr<'a>) {
        match expr.classify() {
            ast::ExprKind::Yield(_) | ast::ExprKind::YieldFrom(_) => self.unsupported = true,
            ast::ExprKind::Lambda(_) => {}
            _ => walk_expr(self, expr.classify()),
        }
    }
}

pub(super) fn suspends_in(body: ast::Suite<'_>) -> bool {
    let mut sites = Yields {
        delegates: true,
        ..Default::default()
    };
    sites.visit_body(body);
    sites.found
}

/// Terminal yield from of an ordinary container has a separate
/// immediate-consumer lowering. Preserve it for existing iterator methods.
pub(super) fn resumable_method(
    method: ast::StmtFunctionDef<'_>,
    kind: crate::classes::MethodKind,
) -> bool {
    if kind != crate::classes::MethodKind::Instance
        || (method.name().as_str().starts_with("__") && method.name().as_str() != "__iter__")
        || method.is_async()
        || !method.decorator_list().is_empty()
    {
        return false;
    }
    if let Some((prelude, (ast::StmtKind::Expr(tail),))) = method
        .body()
        .split_last_chunk()
        .map(|(tail, [node0])| (tail, (node0.classify(),)))
        && matches!(tail.value().classify(), ast::ExprKind::YieldFrom(_))
        && !records::early_generator_exit(prelude)
    {
        return false;
    }
    let mut sites = Yields {
        delegates: true,
        ..Default::default()
    };
    sites.visit_body(method.body());
    sites.found && !sites.unsupported
}

/// Keep the item annotation separate from the result of exhausting a
/// frame. The caller receives a cursor and the producer returns None.
pub(super) fn method_item(
    method: &mut Declaration<'_>,
    context: records::MethodContext,
    graph: &SourceGraph,
    module: ModuleId,
    classes: &ClassInfo<'_>,
    types: &Types,
) -> Result<Option<Item>, Report> {
    let Some(ast::ExprKind::Subscript(result)) =
        method.node().returns().map(|node| node.classify())
    else {
        return Ok(None);
    };
    if graph.resolve_type(module, result.value()) != Some(Binding::Intrinsic(Intrinsic::Iterator))
        || !resumable_method(method.node(), context.kind(classes.declarations))
    {
        return Ok(None);
    }
    let element = annotation_in_class(
        result.slice(),
        graph,
        module,
        classes.declarations,
        types,
        Some(context.class),
    )?;
    if types.may_own_file(element, &classes.fields, true) {
        return Err(graph.modules[module].diagnostic(
            &result.slice(),
            "a yielded element cannot own a finalizable resource",
        ));
    }
    let range = result.range();
    method.void_frame(range, false);
    Ok(Some(Item::Known(element)))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Item {
    Pending,
    Known(Type),
}

/// A guarded header and a fresh terminal row producer can share one
/// nominal item layout. The ordinary checker still validates both calls,
/// the local binding and the registered child's result at the delegation.
fn delegated_row_owner(
    graph: &SourceGraph,
    module: ModuleId,
    function: ast::StmtFunctionDef<'_>,
    decorators: ast::NodeList<'_, ast::kind::Decorator>,
) -> Option<DefinitionId> {
    let Some((prelude, (ast::StmtKind::If(guard), ast::StmtKind::Expr(tail)))) = function
        .body()
        .split_last_chunk()
        .map(|(tail, [node0, node1])| (tail, (node0.classify(), node1.classify())))
    else {
        return None;
    };
    if function.is_async() || !decorators.is_empty() || !guard.elif_else_clauses().is_empty() {
        return None;
    }
    let (ast::StmtKind::Expr(head), setup) = guard
        .body()
        .split_last()
        .map(|(stmt, prefix)| (stmt.classify(), prefix))?
    else {
        return None;
    };
    let header = head.value().as_yield_expr()?.value()?;
    let item = header.as_call_expr()?;
    let Binding::Definition(owner) = graph.resolve(module, item.func())? else {
        return None;
    };
    let ast::ExprKind::YieldFrom(delegate) = tail.value().classify() else {
        return None;
    };
    let call = delegate.value().as_call_expr()?;
    let name = call.func().as_name_expr()?;
    let Binding::Definition(id) = graph.resolve(module, call.func())? else {
        return None;
    };
    if id.module != module {
        return None;
    }
    let ast::StmtKind::FunctionDef(child) =
        (graph.modules[module].parsed.suite().get(id.statement)?).classify()
    else {
        return None;
    };
    if child.name().id() != name.id()
        || child.returns().is_some()
        || namedtuples::tokenizer_row_owner(graph, module, child) != Some(owner)
    {
        return None;
    }
    let mut other = Yields::default();
    other.visit_body(prelude);
    other.visit_expr(guard.test());
    other.visit_body(setup);
    other.visit_expr(header);
    other.visit_expr(delegate.value());
    (!(other.found || other.unsupported)).then_some(owner)
}

/// A child used with both a direct reader and a delegated reader can
/// require two callback return ABIs. Check the same source body twice,
/// keeping the direct signature unchanged and dispatching the fresh child
/// by the resolved definition and source position, never a runtime cast.
pub(super) fn split_row_calls<'a>(
    graph: &SourceGraph,
    signatures: &HashMap<DefinitionId, Signature>,
    classes: &mut ClassInfo,
    definitions: &mut Vec<FunctionDefinition<'a>>,
    owners: &mut Vec<DefinitionId>,
    inference: &inference::Inference,
) {
    struct Direct<'a> {
        graph: &'a SourceGraph,
        id: DefinitionId,
        found: bool,
    }
    impl<'ast> Visitor<'ast> for Direct<'_> {
        fn visit_expr(&mut self, expr: ast::Expr<'ast>) {
            if let ast::ExprKind::Call(call) = expr.classify()
                && call.arguments().args().len() == 1
                && call.func().is_name_expr()
                && self.graph.resolve(self.id.module, call.func())
                    == Some(Binding::Definition(self.id))
            {
                self.found = true;
            }
            if !self.found {
                walk_expr(self, expr.classify());
            }
        }
    }

    let original_len = definitions.len();
    for index in 0..original_len {
        let (module, parent, signature) = &definitions[index];
        let module = *module;
        if !classes.producer_items.contains_key(&signature.id)
            || delegated_row_owner(graph, module, parent.node(), parent.node().decorator_list())
                .is_none()
        {
            continue;
        }
        let Some(ast::StmtKind::Expr(last)) =
            parent.node().body().last().map(|node| node.classify())
        else {
            continue;
        };
        let ast::ExprKind::YieldFrom(tail) = last.value().classify() else {
            continue;
        };
        let Some(call) = tail.value().as_call_expr() else {
            continue;
        };
        let Some(Binding::Definition(id)) = graph.resolve(module, call.func()) else {
            continue;
        };
        let Some(child) = signatures.get(&id) else {
            continue;
        };
        let Some(&element) = classes.producer_items.get(&child.id) else {
            continue;
        };
        if call.arguments().args().len() != 2
            || child.params.len() != 3
            || child.method.is_some()
            || child.asynchronous
        {
            continue;
        }
        let mut direct = Direct {
            graph,
            id,
            found: false,
        };
        for (origin, function, _) in &definitions[..original_len] {
            if *origin == module {
                direct.visit_body(function.node().body());
            }
            if direct.found {
                break;
            }
        }
        if !direct.found {
            continue;
        }
        let key = (module, call.range());
        let mut copy = child.clone();
        copy.id = inference.duplicate_producer(child.id);
        debug_assert_eq!(copy.id, definitions.len());
        let body = definitions[child.id].1.clone();
        classes.producer_items.insert(copy.id, element);
        classes.delegated_rows.insert(key, (child.id, copy.clone()));
        owners.push(id);
        definitions.push((module, body, copy));
    }
}

impl Checker<'_> {
    /// A local target can hide a static name only when all reads are
    /// dominated by the store, and the semantic index confirms its scope.
    pub(super) fn local_shadow_targets(&self, body: ast::Suite<'_>) -> HashSet<TextRange> {
        struct References<'a>(&'a str, usize);
        impl<'ast> Visitor<'ast> for References<'_> {
            fn visit_expr(&mut self, expr: ast::Expr<'ast>) {
                if matches!(expr.classify(), ast::ExprKind::Name(n) if n.id() == self.0) {
                    self.1 += 1;
                }
                walk_expr(self, expr.classify());
            }
        }
        let mut targets = HashSet::new();
        // A simple assignment can introduce an ordinary local with the
        // spelling of a module function. Require an unconditional store,
        // no earlier read (including the RHS), and an indexed local target.
        // Reads preceding an assignment must never call the module function.
        for (index, statement) in body.iter().enumerate() {
            let name = match statement.classify() {
                ast::StmtKind::Assign(assign) if assign.targets().len() == 1 => {
                    assign.targets().at(0).as_name_expr()
                }
                ast::StmtKind::AnnAssign(assign) if assign.value().is_some() => {
                    assign.target().as_name_expr()
                }
                _ => None,
            };
            let Some(name) = name else { continue };
            let Some(Binding::Definition(id)) =
                self.graph.modules[self.module].bindings.get(name.id())
            else {
                continue;
            };
            if !self.graph.modules[id.module]
                .parsed
                .syntax()
                .body()
                .at(id.statement)
                .is_function_def_stmt()
                || !self
                    .graph
                    .session
                    .function_local_target(self.module, name.range())
            {
                continue;
            }
            let mut prior = References(name.id(), 0);
            prior.visit_body(body.slice(..=index));
            if prior.1 == 1 {
                targets.insert(name.range());
            }
        }
        // An import may also be shadowed by a loop target read only
        // inside that loop's body.
        let mut inspect = |stmt: ast::Stmt<'_>| {
            let ast::StmtKind::For(loop_) = stmt.classify() else {
                return;
            };
            let ast::ExprKind::Name(name) = loop_.target().classify() else {
                return;
            };
            if loop_.is_async()
                || !matches!(
                    self.graph.modules[self.module].bindings.get(name.id()),
                    Some(Binding::Module(_) | Binding::IntrinsicModule(_))
                )
                || !self
                    .graph
                    .session
                    .function_local_target(self.module, name.range())
            {
                return;
            }
            let mut all = References(name.id(), 0);
            let mut inside = References(name.id(), 0);
            all.visit_body(body);
            inside.visit_body(loop_.body());
            if all.1 == inside.1 + 1 {
                targets.insert(name.range());
            }
        };
        for stmt in body {
            inspect(stmt);
            if let ast::StmtKind::Try(block) = stmt.classify() {
                for stmt in block.body() {
                    inspect(stmt);
                }
            }
        }
        targets
    }

    /// A local whose sole read is the immediately following iteration can
    /// hold a cursor in either arm. The list arm must still materialize the
    /// complete list inside its original scope (including any with block).
    pub(super) fn iteration_list_joins(&self, body: ast::Suite<'_>) -> HashMap<TextRange, Type> {
        let mut joins = HashMap::new();
        if self.classes.producer_items.is_empty() {
            return joins;
        }
        struct Uses<'a> {
            name: &'a str,
            count: usize,
        }
        impl<'ast> Visitor<'ast> for Uses<'_> {
            fn visit_expr(&mut self, expr: ast::Expr<'ast>) {
                if matches!(expr.classify(), ast::ExprKind::Name(n) if n.id() == self.name) {
                    self.count += 1;
                }
                walk_expr(self, expr.classify());
            }
        }
        fn tail(suite: ast::Suite<'_>) -> Option<(ast::ExprName<'_>, ast::ExprCall<'_>)> {
            let last = match (suite.last()?).classify() {
                ast::StmtKind::With(w) if !w.is_async() => w.body().last()?,
                other => other.view(),
            };
            let ast::StmtKind::Assign(a) = last.classify() else {
                return None;
            };
            let Some([ast::ExprKind::Name(n)]) = a
                .targets()
                .as_array()
                .map(|nodes| nodes.map(|node| node.classify()))
            else {
                return None;
            };
            Some((n, a.value().as_call_expr()?))
        }
        let inspect = |pair: ast::Suite<'_>| {
            let Some([ast::StmtKind::If(branch), ast::StmtKind::For(consume)]) = pair
                .as_array()
                .map(|nodes| nodes.map(|node| node.classify()))
            else {
                return None;
            };
            let [other] = branch.elif_else_clauses().as_array()?;
            let (left, list) = tail(branch.body())?;
            let (right, generator) = tail(other.body())?;
            if consume.is_async()
                || other.test().is_some()
                || left.id() != right.id()
                || consume.iter().as_name_expr()?.id() != left.id()
                || !self.unshadowed_builtin(list.func(), "list")
                || !list.arguments().keywords().is_empty()
            {
                return None;
            }
            let Some([ast::ExprKind::Call(value)]) = list
                .arguments()
                .args()
                .as_array()
                .map(|nodes| nodes.map(|node| node.classify()))
            else {
                return None;
            };
            let (_, Item::Known(item)) =
                self.generator_signature(self.resolve(generator.func()))?
            else {
                return None;
            };
            let (_, Item::Known(eager)) = self.generator_signature(self.resolve(value.func()))?
            else {
                return None;
            };
            if eager != item {
                return None;
            }
            let mut uses = Uses {
                name: left.id(),
                count: 0,
            };
            uses.visit_body(body);
            (uses.count == 3).then_some((left.range(), item))
        };
        joins.extend(imre_ast::statement_pairs(body).filter_map(inspect));
        for stmt in body {
            if let ast::StmtKind::Try(block) = stmt.classify() {
                joins.extend(imre_ast::statement_pairs(block.body()).filter_map(inspect));
            }
        }
        joins
    }
}

pub(super) fn item_type(
    function: ast::StmtFunctionDef<'_>,
    decorators: ast::NodeList<'_, ast::kind::Decorator>,
    graph: &SourceGraph,
    module: usize,
    classes: &ClassInfo,
    types: &Types,
    contract: &mut Option<function_generics::Contract>,
) -> Result<Option<Item>, String> {
    if function.returns().is_none()
        && let Some(owner) = delegated_row_owner(graph, module, function, decorators)
        && let Some(id) = classes.declarations.ids.get(&owner)
        && let Some(layout) = classes.declarations.tuples.get(id)
        && !types.may_own_file(layout.ty, &classes.fields, true)
    {
        return Ok(Some(Item::Known(layout.ty)));
    }
    // A direct tokenizer loop with one unmodified namedtuple conversion
    // has a closed item type even without an Iterator annotation.
    if function.returns().is_none()
        && let Some(owner) = namedtuples::tokenizer_row_owner(graph, module, function)
        && let Some(id) = classes.declarations.ids.get(&owner)
        && let Some(layout) = classes.declarations.tuples.get(id)
        && !types.may_own_file(layout.ty, &classes.fields, true)
    {
        let mut other = Yields::default();
        let (last, prefix) = function.body().split_last().unwrap();
        other.visit_body(prefix);
        let loop_ = match last.classify() {
            ast::StmtKind::For(f) => f,
            ast::StmtKind::Try(block) => {
                // Row-owner validation has excluded else and finally. A
                // handler cannot suspend, including during close or failure.
                for handler in block.handlers() {
                    other.visit_except_handler(handler);
                }
                let Some([ast::StmtKind::For(f)]) = block
                    .body()
                    .as_array()
                    .map(|nodes| nodes.map(|node| node.classify()))
                else {
                    return Ok(None);
                };
                f
            }
            _ => return Ok(None),
        };
        other.visit_expr(loop_.iter());
        if let Some([ast::StmtKind::Expr(tail)]) = loop_
            .body()
            .as_array()
            .map(|nodes| nodes.map(|node| node.classify()))
            && let Some(item) = tail.value().as_yield_expr().and_then(|y| y.value())
        {
            other.visit_expr(item);
            if !(other.found || other.unsupported) {
                return Ok(Some(Item::Known(layout.ty)));
            }
        }
    }
    let result = match function.returns() {
        items0
            if let Some(ast::ExprKind::Subscript(result)) = items0.map(|node| node.classify())
                && graph.resolve_type(module, result.value())
                    == Some(Binding::Intrinsic(Intrinsic::Iterator)) =>
        {
            Some(result)
        }
        None if function.decorator_list().is_empty()
            && !function.is_async()
            && graph.session.is_generator_definition(module, function) =>
        {
            None
        }
        _ => return Ok(None),
    };
    // The full signature table is available when the body is lowered.
    // A declared element layout lets a delegation refer to a generator
    // defined later in this module, including through a recursive cycle.
    let mut yields = Yields {
        delegates: result.is_some(),
        ..Default::default()
    };
    yields.visit_body(function.body());
    if yields.unsupported || (yields.found && (function.is_async() || !decorators.is_empty())) {
        return Err(graph.modules[module].error(
            &function,
            "a generator requires standalone yields or typed delegation outside handlers and cleanup",
        ));
    }
    // An Iterator annotation can also describe an ordinary function.
    if !yields.found {
        return Ok(None);
    }
    let Some(result) = result else {
        return Ok(Some(Item::Pending));
    };
    let element = match annotation(result.slice(), graph, module, classes.declarations, types) {
        Ok(element) => element,
        Err(error) => {
            let shape = function_generics::Contract::discover(graph, module, function);
            if !shape.output() {
                return Err(error.into());
            }
            // Infer from actual yields, then check the complete return
            // annotation against the settled parameter types.
            *contract = Some(shape);
            return Ok(Some(Item::Pending));
        }
    };
    if types.may_own_file(element, &classes.fields, true) {
        return Err(graph.modules[module].error(
            &result.slice(),
            "a yielded element cannot own a finalizable resource",
        ));
    }
    Ok(Some(Item::Known(element)))
}

/// Only row-local scalar expressions are moved into the consumer. In particular
/// calls into user code still run with the producer's own suspended call stack.
fn projection(checker: &Checker<'_>, row: &[&str], expr: ast::Expr<'_>) -> bool {
    let local = |value: ast::Expr<'_>| projection(checker, row, value);
    match expr.classify() {
        ast::ExprKind::Name(name) => row.contains(&name.id()),
        ast::ExprKind::NumberLiteral(_)
        | ast::ExprKind::StringLiteral(_)
        | ast::ExprKind::BooleanLiteral(_) => true,
        ast::ExprKind::UnaryOp(op) => local(op.operand()),
        ast::ExprKind::BinOp(op) => local(op.left()) && local(op.right()),
        ast::ExprKind::Compare(test) => test.operands().iter().all(local),
        ast::ExprKind::BoolOp(op) => op.values().iter().all(local),
        ast::ExprKind::Call(call) if call.arguments().keywords().is_empty() => {
            let scalar = match call.func().classify() {
                ast::ExprKind::Name(name) => {
                    matches!(name.id(), "int" | "len")
                        && !row.contains(&name.id())
                        && checker.unshadowed_builtin(call.func(), name.id())
                }
                ast::ExprKind::Attribute(method) => {
                    matches!(
                        method.attr().as_str(),
                        "strip" | "rstrip" | "lstrip" | "startswith" | "endswith"
                    ) && local(method.value())
                }
                _ => false,
            };
            scalar && call.arguments().args().iter().all(local)
        }
        _ => false,
    }
}

/// Recognize a single file clause without a prologue or loop-carried state.
fn file_expression(
    producer: &Checker<'_>,
    param: &str,
    loop_: ast::StmtFor<'_>,
) -> Option<ast::Tree<ast::kind::ExprGenerator>> {
    if !loop_.orelse().is_empty() || loop_.is_async() {
        return None;
    }
    let row = match (loop_.iter().classify(), loop_.target().classify()) {
        (ast::ExprKind::Name(source), ast::ExprKind::Name(item)) if source.id() == param => {
            vec![item.id()]
        }
        (ast::ExprKind::Call(call), ast::ExprKind::Tuple(target))
            if producer.unshadowed_builtin(call.func(), "enumerate")
                && call.arguments().keywords().is_empty()
                && matches!(call.arguments().args().as_array().map(|nodes|nodes.map(|node|node.classify())), Some([ast::ExprKind::Name(source)]) if source.id() == param) =>
        {
            let Some([ast::ExprKind::Name(index), ast::ExprKind::Name(item)]) = target
                .elts()
                .as_array()
                .map(|nodes| nodes.map(|node| node.classify()))
            else {
                return None;
            };
            vec![index.id(), item.id()]
        }
        _ => return None,
    };
    if row.contains(&param) || row.contains(&"enumerate") {
        return None;
    }
    let mut body = loop_.body();
    let mut ifs = Vec::new();
    while let Some([ast::StmtKind::If(guard)]) = body
        .as_array()
        .map(|nodes| nodes.map(|node| node.classify()))
    {
        if !guard.elif_else_clauses().is_empty() || !projection(producer, &row, guard.test()) {
            return None;
        }
        ifs.push(guard.test());
        body = guard.body();
    }
    let Some([ast::StmtKind::Expr(tail)]) = body
        .as_array()
        .map(|nodes| nodes.map(|node| node.classify()))
    else {
        return None;
    };
    let value = tail.value().as_yield_expr()?.value()?;
    if !projection(producer, &row, value) {
        return None;
    }
    let range = loop_.range();
    let mut b = ast::Builder::for_rewrite();
    let elt = b.copy_node(value);
    let target = b.copy_node(loop_.target());
    let iter = b.copy_node(loop_.iter());
    let conditions: Vec<_> = ifs
        .into_iter()
        .map(|condition| b.copy_node(condition))
        .collect();
    let ifs = b.list(conditions);
    let clause = b.add(ast::build::Comprehension {
        range,
        iter,
        target,
        ifs,
        is_async: false,
    });
    let generators = b.list([clause]);
    let expr = b.add(ast::build::ExprGenerator {
        range,
        elt,
        generators,
        parenthesized: true,
    });
    Some(b.finish_tree(expr))
}

impl Checker<'_> {
    /// Construct a fresh, unstarted frame on every call. The source body
    /// keeps the ordinary suspension ABI, including throw and close edges.
    /// Only the entry exposed as a callable returns a cursor.
    pub(super) fn generator_factory(
        &self,
        target: usize,
        locals: Vec<Type>,
        item: Type,
    ) -> comprehensions::Helper {
        let fields = locals
            .iter()
            .enumerate()
            .map(|(slot, &ty)| Expr::local(slot, ty))
            .collect();
        let frame = self.framed_call(
            ir::ProcessOperation::ContextNew { function: target },
            Type::GeneratorContext,
            fields,
        );
        let returns = self.types.cursor(item);
        let result = Expr {
            ty: returns,
            kind: ExprKind::Builtin(Builtin::GeneratorCursor, vec![frame]),
        };
        comprehensions::Helper {
            module: self.module,
            function: ir::Function {
                params: (0..locals.len()).collect(),
                returns,
                locals,
                body: vec![Statement::Return(result)],
            },
            calls: HashSet::from([target]),
            binding_reads: HashSet::new(),
            source_frame: false,
        }
    }

    pub(super) fn producer_element(
        &self,
        call: ast::ExprCall<'_>,
        signature: &Signature,
        item: Item,
    ) -> Result<Type, Failure> {
        // Argument binding above can resolve the producer inputs even
        // when its first item still depends on another inference round.
        let Item::Known(element) = item else {
            if self.inference.is_none() {
                return Err(error(
                    self.source,
                    &call,
                    "cannot infer generator item. Add an Iterator annotation",
                ));
            }
            return Err(Failure::Pending {
                dependency: super::phase::Dependency::Signature {
                    id: signature.id,
                    missing_callable_parameters: false,
                },
                module: self.module,
                range: call.range(),
            });
        };
        Ok(element)
    }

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
        let function = self.graph.modules[id.module]
            .parsed
            .suite()
            .at(id.statement)
            .as_function_def_stmt()?;
        let Some([ast::StmtKind::For(loop_)]) = self
            .function_statements(function)
            .as_array()
            .map(|nodes| nodes.map(|node| node.classify()))
        else {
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
        producer.frame = LexicalFrame::Named(function.name().id().into());
        producer.locals.clone_from(&self.locals);
        producer
            .bind_function_signature(function, signature, |_| {})
            .ok()?;
        let capture = *producer.names.get(&param.name)?;
        let generator = file_expression(&producer, &param.name, loop_)?;
        let mut pull = producer
            .generator_input(generator.root(), Some(element), None, None)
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
        producer.source_reads().visit_body(function.body());
        self.locals = producer.locals;
        self.binding_reads
            .get_mut()
            .extend(producer.binding_reads.into_inner());
        Some(pull)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn close_unwinds_past_only_handlers_that_cannot_match_generator_exit() {
        for handler in [
            "",
            " BaseException",
            " GeneratorExit",
            " (ValueError, GeneratorExit)",
        ] {
            let source = format!(
                "from collections.abc import Iterator\ndef rows() -> Iterator[int]:\n    try:\n        yield 1\n    except{handler}:\n        pass\nprint(list(rows()))\n"
            );
            let error = crate::check(&source).unwrap_err();
            assert!(error.contains("GeneratorExit"), "{error}");
        }
    }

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
