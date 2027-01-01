//! Read-only observations of typed sequence parameters.

use ruff_python_ast::visitor::{Visitor, walk_comprehension, walk_expr, walk_stmt};

use super::*;
use std::result::Result;

/// A source-level Iterable has no guarantee that the callee won't
/// retain or mutate the actual list. Only a parameter observed solely
/// as the input of a synchronous iteration can share the read-only
/// list/tuple ABI. A generator or a closure can extend the borrow.
pub(super) fn iteration_only(
    graph: &SourceGraph,
    module: ModuleId,
    function: &ast::StmtFunctionDef,
    name: &str,
) -> bool {
    if function.is_async || !function.decorator_list.is_empty() || function.type_params.is_some() {
        return false;
    }
    struct Iteration<'a> {
        graph: &'a SourceGraph,
        module: ModuleId,
        name: &'a str,
        inputs: HashSet<TextRange>,
        valid: bool,
        seen: bool,
    }
    impl Iteration<'_> {
        fn input(&mut self, iter: &ast::Expr) {
            // Only an immediately consumed, unshadowed builtin is a
            // transparent adapter. Its start still undergoes normal
            // visitation, including a second read or rebind of the input.
            let iter = if let ast::Expr::Call(call) = iter
                && self
                    .graph
                    .reads_builtin(self.module, &call.func, "enumerate")
                && let Some((source, _)) = pipelines::enumerate_arguments(call)
            {
                source
            } else {
                iter
            };
            if matches!(iter,ast::Expr::Name(n) if n.id==self.name) {
                self.inputs.insert(iter.range());
            }
        }
    }
    impl<'ast> Visitor<'ast> for Iteration<'_> {
        fn visit_stmt(&mut self, stmt: &'ast ast::Stmt) {
            match stmt {
                ast::Stmt::For(loop_) if !loop_.is_async => self.input(&loop_.iter),
                ast::Stmt::ClassDef(_)
                | ast::Stmt::FunctionDef(_)
                | ast::Stmt::Nonlocal(_)
                | ast::Stmt::Global(_) => {
                    self.valid = false;
                    return;
                }
                _ => {}
            }
            walk_stmt(self, stmt);
        }
        fn visit_comprehension(&mut self, clause: &'ast ast::Comprehension) {
            if !clause.is_async {
                self.input(&clause.iter);
            }
            walk_comprehension(self, clause);
        }
        fn visit_expr(&mut self, expr: &'ast ast::Expr) {
            match expr {
                ast::Expr::Name(n) if n.id == self.name => {
                    self.seen = true;
                    self.valid &=
                        n.ctx == ast::ExprContext::Load && self.inputs.remove(&expr.range());
                }
                ast::Expr::Lambda(_) | ast::Expr::Generator(_) => {
                    self.valid &= !ast::helpers::any_over_expr(
                        expr,
                        |sub| matches!(sub,ast::Expr::Name(n) if n.id==self.name),
                    );
                    return;
                }
                ast::Expr::Yield(_) | ast::Expr::YieldFrom(_) | ast::Expr::Await(_) => {
                    self.valid = false;
                    return;
                }
                _ => {}
            }
            walk_expr(self, expr);
        }
    }
    let mut read = Iteration {
        graph,
        module,
        name,
        inputs: HashSet::new(),
        valid: true,
        seen: false,
    };
    read.visit_body(&function.body);
    read.valid && read.seen && read.inputs.is_empty()
}

/// An initializer may forward a sequence to an explicitly read-only
/// parameter of its lexical base. Keep the ordinary argument checker
/// responsible for matching element types and enforcing arity.
fn forwarded_reads(
    graph: &SourceGraph,
    module: ModuleId,
    function: &ast::StmtFunctionDef,
    context: records::MethodContext,
    classes: &Classes,
    parameter: &str,
) -> Option<HashSet<TextRange>> {
    let class = &classes.definitions[context.class];
    if class.initializer != Some(context.index) || function.name.as_str() != "__init__" {
        return None;
    }
    let origin = &classes.definitions[classes.ids[&class.method_origins[context.index]]];
    let parent = &classes.definitions[origin.storage_base?];
    let index = parent.initializer?;
    if parent.generated_initializer || parent.forwarder.is_some() {
        return None;
    }
    let base_module = parent.method_origins[index].module;
    let inputs = &parent.methods[index].parameters;
    let mut sites = HashSet::new();
    let sequence = |param: &ast::ParameterWithDefault| {
        let Some(mut value) = param.annotation() else {
            return false;
        };
        if let ast::Expr::BinOp(binary) = value
            && binary.op == ast::Operator::BitOr
            && binary.right.is_none_literal_expr()
        {
            value = &binary.left;
        }
        matches!(value, ast::Expr::Subscript(subscript)
            if annotations::sequence_annotation(graph.resolve_type(base_module, &subscript.value)))
    };
    for stmt in &function.body {
        let ast::Stmt::Expr(expr) = stmt else {
            continue;
        };
        let Some(call) = expr.value.as_call_expr() else {
            continue;
        };
        if !crate::classes::resolved_super_init(graph, module, call) {
            continue;
        }
        for (arg, target) in call
            .arguments
            .args
            .iter()
            .zip(inputs.posonlyargs.iter().chain(inputs.args.iter()).skip(1))
        {
            if arg.is_starred_expr() {
                break;
            }
            if arg.as_name_expr().is_some_and(|n| n.id == parameter) && sequence(target) {
                sites.insert(arg.range());
            }
        }
        for kw in &call.arguments.keywords {
            if let Some(name) = &kw.arg
                && kw.value.as_name_expr().is_some_and(|n| n.id == parameter)
                && inputs
                    .args
                    .iter()
                    .chain(inputs.kwonlyargs.iter())
                    .any(|p| p.name().as_str() == name.as_str() && sequence(p))
            {
                sites.insert(kw.value.range());
            }
        }
    }
    Some(sites)
}

/// Locate the first dominating rebind of a sequence parameter to a
/// freshly materialized list. The input is evaluated before assignment.
/// A captured name could otherwise keep referring to the old slot.
fn list_copy(function: &ast::StmtFunctionDef, parameter: &str) -> Option<TextRange> {
    for statement in &function.body {
        if !matches!(
            statement,
            ast::Stmt::Expr(_) | ast::Stmt::Assert(_) | ast::Stmt::Assign(_)
        ) || ast::helpers::any_over_body(std::slice::from_ref(statement), |expr| {
            matches!(
                expr,
                ast::Expr::Lambda(_) | ast::Expr::Generator(_) | ast::Expr::Named(_)
            )
        }) {
            return None;
        }
        if let ast::Stmt::Assign(assign) = statement
            && let [ast::Expr::Name(target)] = assign.targets.as_slice()
            && target.id == parameter
        {
            let ast::Expr::ListComp(comp) = &*assign.value else {
                return None;
            };
            let [clause] = comp.generators.as_slice() else {
                return None;
            };
            if clause.is_async
                || !matches!(&clause.iter, ast::Expr::Name(input) if input.id == parameter)
                || !matches!(&clause.target, ast::Expr::Name(item) if item.id != parameter)
            {
                return None;
            }
            return Some(target.range());
        }
    }
    None
}

/// Keep a source proof for lowering. A tuple-only call site may have
/// specialized the incoming parameter to a different physical layout.
pub(super) fn list_copies(
    function: &ast::StmtFunctionDef,
    graph: &SourceGraph,
    module: ModuleId,
) -> HashSet<TextRange> {
    function
        .parameters
        .iter_non_variadic_params()
        .filter_map(|param| {
            let sub = param.annotation()?.as_subscript_expr()?;
            if param.default.is_some()
                || !annotations::sequence_annotation(graph.resolve_type(module, &sub.value))
            {
                return None;
            }
            list_copy(function, param.name().as_str())
        })
        .collect()
}

/// Parameter layout selected from all observations, including local
/// replacements. A conditional tuple store needs a tag even when every
/// caller currently passes a list.
pub(super) enum Layout {
    List,
    Specialize,
    ListOrTuple,
    /// The caller's list or tuple remains observable after the call.
    PreserveOwner,
}

pub(super) fn check_reads(
    function: &ast::StmtFunctionDef,
    parameter: &str,
    empty_tuple_default: bool,
    initializer: (Option<records::MethodContext>, &Classes),
    graph: &SourceGraph,
    module: ModuleId,
    source: &str,
) -> Result<Layout, String> {
    let (method, classes) = initializer;
    let mut reads = Reads {
        parameter,
        constructors: Some((classes, comprehensions::function_reads(function))),
        access: if empty_tuple_default {
            Access::DefaultSequence
        } else {
            Access::Sequence
        },
        tuple_reads: !empty_tuple_default,
        tuple_store: false,
        forwarded_default: false,
        graph,
        module,
        allowed: method
            .and_then(|context| {
                forwarded_reads(graph, module, function, context, classes, parameter)
            })
            .unwrap_or_default(),
        invalid: None,
    };
    let copied = (!empty_tuple_default)
        .then(|| list_copy(function, parameter))
        .flatten();
    let receiver = method
        .filter(|m| classes.definitions[m.class].initializer == Some(m.index))
        .and_then(|_| function.parameters.iter_non_variadic_params().next())
        .map(|p| p.name().as_str());
    let mut stored = false;
    for statement in &function.body {
        // A field outlives the call. Keep both owners behind their
        // ordinary sequence tag, so mutations through another alias
        // remain visible. The normal field binder still checks stores.
        if let Some(receiver) = receiver
            && let Some(([target], value)) =
                crate::classes::initializer_assignment(function, statement)
            && crate::classes::receiver_field(target, receiver).is_some()
            && reads.allow(value)
        {
            stored = true;
        }
        if let ast::Stmt::Assign(assign) = statement
            && let [target] = assign.targets.as_slice()
            && copied == Some(target.range())
        {
            // The result is fresh, but every use in the body or filter
            // of the comprehension must still be a read-only use.
            reads.visit_expr(&assign.value);
            break;
        }
        // A direct conversion reads the incoming sequence once, then
        // publishes an independent deque. Later reads use the new binding.
        if !empty_tuple_default
            && let ast::Stmt::Assign(assign) = statement
            && let [target] = assign.targets.as_slice()
            && deque_copy(parameter, target, &assign.value, |callee| {
                let mut root = callee;
                while let ast::Expr::Attribute(attr) = root {
                    root = &attr.value;
                }
                let name = root.as_name_expr()?.id.as_str();
                if !comprehensions::function_reads(function).contains(name) {
                    return None;
                }
                graph.resolve(module, callee)
            })
        {
            break;
        }
        reads.visit_stmt(statement);
    }
    if let Some(expr) = reads.invalid {
        Err(diagnostic_message(
            source,
            expr,
            if empty_tuple_default {
                "a Sequence parameter with an empty tuple default supports iteration, truth tests, map(str, ...), len, and forwarding to typed sequence parameters"
            } else {
                "a Sequence parameter supports iteration, truth tests, map(str, ...), len, set, tuple, list, sorted, read-only indexing, and forwarding to checked initializers or iteration-only parameters"
            },
        ))
    } else {
        Ok(if reads.forwarded_default || stored {
            Layout::PreserveOwner
        } else if !reads.tuple_reads {
            Layout::List
        } else if reads.tuple_store {
            Layout::ListOrTuple
        } else {
            Layout::Specialize
        })
    }
}

/// Recognize the same direct parameter replacement during the read
/// check and lowering. An aliased import must still resolve to deque.
pub(super) fn deque_copy(
    parameter: &str,
    target: &ast::Expr,
    value: &ast::Expr,
    resolve: impl FnOnce(&ast::Expr) -> Option<Binding>,
) -> bool {
    let Some(call) = value.as_call_expr() else {
        return false;
    };
    matches!(target, ast::Expr::Name(dest) if dest.id == parameter)
        && matches!(call.arguments.args.as_ref(), [ast::Expr::Name(source)] if source.id == parameter)
        && call.arguments.keywords.is_empty()
        && resolve(&call.func) == Some(Binding::Intrinsic(Intrinsic::Deque))
}

impl Checker<'_> {
    /// A branch may discard its input by assigning [] before a final
    /// list(source). Use a fresh empty owner of the incoming layout when
    /// the only remaining reads materialize a list. The old owner may
    /// still be visible through another binding, so never clear it in place.
    pub(super) fn empty_sequence_copy(&self, target: &ast::Expr, rhs: &ast::Expr) -> bool {
        let Some(target) = target.as_name_expr() else {
            return false;
        };
        let name = target.id.as_str();
        let Some(slot) = self.stored_name(name) else {
            return false;
        };
        if self.module_scope
            || self.in_try_body
            || !self.named_generators.is_empty()
            || self
                .local_functions
                .values()
                .any(|f| f.may_capture(slot, name))
            || self.declared_slots.contains_key(&slot)
        {
            return false;
        }
        struct Uses<'a, 'db> {
            checker: &'a Checker<'db>,
            name: &'a str,
            copied: bool,
            observed: bool,
        }
        impl<'a> Visitor<'a> for Uses<'_, '_> {
            fn visit_expr(&mut self, expr: &'a ast::Expr) {
                if let ast::Expr::Call(call) = expr
                    && matches!(call.arguments.args.as_ref(), [ast::Expr::Name(arg)] if arg.id == self.name)
                    && call.arguments.keywords.is_empty()
                    && self.checker.unshadowed_builtin(&call.func, "list")
                {
                    self.copied = true;
                    return;
                }
                if matches!(expr, ast::Expr::Name(value) if value.id == self.name)
                    || expr.is_lambda_expr()
                    || imre_ast::comprehension::Plan::from_expr(expr).is_some()
                {
                    self.observed = true;
                    return;
                }
                walk_expr(self, expr);
            }
            fn visit_stmt(&mut self, stmt: &'a ast::Stmt) {
                if matches!(stmt, ast::Stmt::FunctionDef(_) | ast::Stmt::ClassDef(_)) {
                    self.observed = true;
                    return;
                }
                walk_stmt(self, stmt);
            }
        }
        for stmt in self.graph.modules[self.module].parsed.suite() {
            let ast::Stmt::FunctionDef(function) = stmt else {
                continue;
            };
            // A single top-level branch proves there is no back edge,
            // exception handler or finally suite with additional uses.
            for (index, stmt) in function.body.iter().enumerate() {
                let ast::Stmt::If(branch) = stmt else {
                    continue;
                };
                let Some(position) = branch.body.iter().position(|inner| {
                    matches!(inner, ast::Stmt::Assign(a)
                        if matches!(a.targets.as_slice(), [stored] if stored.range() == target.range())
                            && a.value.range() == rhs.range())
                }) else { continue; };
                let mut uses = Uses {
                    checker: self,
                    name,
                    copied: false,
                    observed: false,
                };
                uses.visit_body(&branch.body[position + 1..]);
                uses.visit_body(&function.body[index + 1..]);
                return uses.copied && !uses.observed;
            }
        }
        false
    }
}

/// A string literal's join fixes the element contract independently of
/// the number of arguments. Limit the inference to a direct return, so
/// no local shadow, rebinding, or deferred body can supply this evidence.
pub(super) fn joined_pack(
    function: &ast::StmtFunctionDef,
    name: &str,
    graph: &SourceGraph,
    module: ModuleId,
) -> bool {
    fn joined(expr: &ast::Expr, name: &str) -> bool {
        match expr {
            ast::Expr::BinOp(b) if b.op == ast::Operator::Add => {
                joined(&b.left, name) || joined(&b.right, name)
            }
            ast::Expr::Call(c) => {
                matches!(&*c.func, ast::Expr::Attribute(a)
                    if a.attr.as_str() == "join" && a.value.is_string_literal_expr())
                    && c.arguments.keywords.is_empty()
                    && matches!(c.arguments.args.as_ref(), [ast::Expr::Name(n)] if n.id == name)
            }
            _ => false,
        }
    }
    fn returned(function: &ast::StmtFunctionDef) -> Option<&ast::Expr> {
        let ret = match function.body.as_slice() {
            [ast::Stmt::Return(r)] => r,
            [ast::Stmt::Expr(doc), ast::Stmt::Return(r)] if doc.value.is_string_literal_expr() => r,
            _ => return None,
        };
        ret.value.as_deref()
    }
    let Some(value) = returned(function) else {
        return false;
    };
    if joined(value, name) {
        return true;
    }
    // A one-step forward to an earlier plain function has the same
    // contract if every argument passes through as the sole spread.
    let mut pending = vec![value];
    while let Some(expr) = pending.pop() {
        if let ast::Expr::BinOp(binary) = expr
            && binary.op == ast::Operator::Add
        {
            pending.push(&binary.left);
            pending.push(&binary.right);
            continue;
        }
        let ast::Expr::Call(call) = expr else {
            continue;
        };
        if !call.arguments.keywords.is_empty()
            || !matches!(call.arguments.args.as_ref(), [ast::Expr::Starred(s)]
                if s.value.as_name_expr().is_some_and(|n| n.id == name))
        {
            return false;
        }
        let Some(Binding::Definition(def)) = graph.resolve(module, &call.func) else {
            return false;
        };
        if def.module != module || !call.func.is_name_expr() {
            return false;
        }
        let ast::Stmt::FunctionDef(callee) = &graph.modules[module].parsed.suite()[def.statement]
        else {
            return false;
        };
        return callee.start() < function.start()
            && callee.decorator_list.is_empty()
            && callee.parameters.len() == 1
            && callee.parameters.vararg.as_deref().is_some_and(|arg| {
                arg.annotation().is_none()
                    && returned(callee).is_some_and(|v| joined(v, arg.name.as_str()))
            });
    }
    false
}

/// Return the pack layout and whether it only needs a borrowed tuple.
/// An object pack uses private list storage and cannot escape through a call.
pub(super) fn pack_layout(
    function: &ast::StmtFunctionDef,
    parameter: &str,
    element: Type,
    types: &Types,
    graph: &SourceGraph,
    module: ModuleId,
    source: &str,
) -> Result<(Type, bool), String> {
    let (access, ty) = if element == Type::ObjectValue {
        // The native percent formatter consumes a list of tagged objects.
        (Access::ObjectPack, types.list(element))
    } else {
        (Access::TuplePack, types.var_tuple(element))
    };
    let mut reads = Reads {
        parameter,
        constructors: None,
        access,
        tuple_reads: matches!(ty, Type::VarTuple(_)),
        tuple_store: false,
        forwarded_default: false,
        graph,
        module,
        allowed: HashSet::new(),
        invalid: None,
    };
    reads.visit_body(&function.body);
    if let Some(expr) = reads.invalid {
        Err(diagnostic_message(
            source,
            expr,
            match reads.access {
                Access::TuplePack => {
                    "a variadic positional parameter supports truth tests, integer reads, iteration, expansion, and len"
                }
                _ => {
                    "a variadic object parameter supports truth tests, iteration, expansion, and len"
                }
            },
        ))
    } else {
        Ok((ty, reads.tuple_reads))
    }
}

enum Access {
    Sequence,
    DefaultSequence,
    TuplePack,
    ObjectPack,
}

struct Reads<'a, 'ast> {
    parameter: &'a str,
    constructors: Option<(&'a Classes<'a>, HashSet<String>)>,
    access: Access,
    tuple_reads: bool,
    tuple_store: bool,
    forwarded_default: bool,
    graph: &'a SourceGraph,
    module: ModuleId,
    allowed: HashSet<TextRange>,
    invalid: Option<&'ast ast::Expr>,
}

impl Reads<'_, '_> {
    fn pack(&self) -> bool {
        matches!(self.access, Access::TuplePack | Access::ObjectPack)
    }

    /// A source initializer (possibly inherited) has its own read proof.
    /// The annotated input can receive the original owner through a cast:
    /// a typing assertion does not narrow a mutable list or its contents.
    fn allow_constructor(&mut self, call: &ast::ExprCall) {
        let Some((classes, free)) = &self.constructors else {
            return;
        };
        let Some(name) = call.func.as_name_expr() else {
            return;
        };
        if !free.contains(name.id.as_str()) || !call.arguments.keywords.is_empty() {
            return;
        }
        let Some(Binding::Definition(def)) = self.graph.resolve(self.module, &call.func) else {
            return;
        };
        let Some(&id) = classes.ids.get(&def) else {
            return;
        };
        let class = &classes.definitions[id];
        let Some(index) = class.initializer else {
            return;
        };
        if class.generated_initializer || class.forwarder.is_some() {
            return;
        }
        let owner = class.method_origins[index].module;
        let params = &class.methods[index].parameters;
        for (arg, formal) in call
            .arguments
            .args
            .iter()
            .zip(params.posonlyargs.iter().chain(params.args.iter()).skip(1))
        {
            if arg.is_starred_expr() {
                break;
            }
            let Some(ast::Expr::Subscript(sub)) = formal.annotation() else {
                continue;
            };
            if formal.default.is_some()
                || !annotations::sequence_annotation(self.graph.resolve_type(owner, &sub.value))
            {
                continue;
            }
            let value = match arg {
                ast::Expr::Call(cast)
                    if cast.arguments.keywords.is_empty()
                        && cast
                            .func
                            .as_name_expr()
                            .is_some_and(|n| free.contains(n.id.as_str()))
                        && self.graph.resolve(self.module, &cast.func)
                            == Some(Binding::Intrinsic(Intrinsic::Cast)) =>
                {
                    let [ast::Expr::Subscript(target), value] = cast.arguments.args.as_ref() else {
                        continue;
                    };
                    if !annotations::sequence_annotation(
                        self.graph.resolve(self.module, &target.value),
                    ) {
                        continue;
                    }
                    value
                }
                _ => arg,
            };
            if matches!(value, ast::Expr::Name(n) if n.id == self.parameter) {
                self.allowed.insert(value.range());
            }
        }
    }

    /// Resolve each incoming operand against the actual source parameter.
    /// The ordinary source-call binder still checks types, duplicate arguments,
    /// required parameters and the concrete container representation.
    fn allow_iteration_arguments(&mut self, call: &ast::ExprCall) {
        let reads = |e: &ast::Expr| matches!(e,ast::Expr::Name(n) if n.id==self.parameter);
        if call.arguments.args.iter().any(|arg| arg.is_starred_expr())
            || call.arguments.keywords.iter().any(|kw| kw.arg.is_none())
            || !call
                .arguments
                .args
                .iter()
                .chain(call.arguments.keywords.iter().map(|kw| &kw.value))
                .any(reads)
        {
            return;
        }
        let Some(Binding::Definition(def)) = self.graph.resolve(self.module, &call.func) else {
            return;
        };
        let Some(ast::Stmt::FunctionDef(callee)) = self.graph.modules[def.module]
            .parsed
            .suite()
            .get(def.statement)
        else {
            return;
        };
        let default = matches!(self.access, Access::DefaultSequence);
        // A function body can shadow a module binding. Only use a resolved
        // module-level declaration as evidence for forwarding.
        let mut root = &*call.func;
        while let ast::Expr::Attribute(attribute) = root {
            root = &attribute.value;
        }
        if !root.as_name_expr().is_some_and(|name| {
            self.constructors
                .as_ref()
                .is_some_and(|(_, free)| free.contains(name.id.as_str()))
        }) {
            return;
        }
        let observer = |param: &ast::ParameterWithDefault| {
            if default {
                // Exposing the actual argument through a checked parameter
                // makes the empty tuple observable. Keep its physical owner,
                // even if the callee can store the sequence or test its type.
                fn accepts(graph: &SourceGraph, module: ModuleId, expr: &ast::Expr) -> bool {
                    match expr {
                        ast::Expr::Subscript(s) => {
                            annotations::sequence_annotation(graph.resolve_type(module, &s.value))
                        }
                        ast::Expr::BinOp(b) if b.op == ast::Operator::BitOr => {
                            accepts(graph, module, &b.left) || accepts(graph, module, &b.right)
                        }
                        _ => false,
                    }
                }
                return callee.decorator_list.is_empty()
                    && param
                        .annotation()
                        .is_some_and(|a| accepts(self.graph, def.module, a));
            }
            let Some(ast::Expr::Subscript(annotation)) = param.annotation() else {
                return false;
            };
            let kind = self.graph.resolve_type(def.module, &annotation.value);
            // The target's own Sequence contract checks all its reads
            // and preserves or rejects this layout at argument binding.
            // An Iterable may instead consume the input as a cursor.
            param.default.is_none()
                && ((matches!(self.access, Access::Sequence)
                    && annotations::sequence_annotation(kind)
                    && callee.decorator_list.is_empty())
                    || ((annotations::sequence_annotation(kind)
                        || kind == Some(Binding::Intrinsic(Intrinsic::Iterable)))
                        && iteration_only(self.graph, def.module, callee, param.name().as_str())))
        };
        let params = &callee.parameters;
        for (arg, param) in call
            .arguments
            .args
            .iter()
            .zip(params.posonlyargs.iter().chain(params.args.iter()))
        {
            if reads(arg) && observer(param) {
                self.forwarded_default |= default;
                self.allowed.insert(arg.range());
            }
        }
        for kw in &call.arguments.keywords {
            if reads(&kw.value)
                && let Some(key) = &kw.arg
                && params
                    .args
                    .iter()
                    .chain(params.kwonlyargs.iter())
                    .any(|p| p.name().as_str() == key.as_str() && observer(p))
            {
                self.forwarded_default |= default;
                self.allowed.insert(kw.value.range());
            }
        }
    }

    fn condition(&mut self, test: &ast::Expr) {
        if let ast::Expr::BoolOp(op) = test {
            for value in &op.values {
                self.condition(value);
            }
        } else {
            self.allow(test);
        }
    }

    /// Only the iterable of the builtin enumerate is a sequence read.
    /// The first iterable of a comprehension runs in the enclosing scope.
    fn allow_enumerate(&mut self, expr: &ast::Expr) {
        if matches!(self.access, Access::Sequence)
            && let ast::Expr::Call(call) = expr
            && self
                .constructors
                .as_ref()
                .is_some_and(|(_, free)| free.contains("enumerate"))
            && self
                .graph
                .reads_builtin(self.module, &call.func, "enumerate")
            && let Some((iterable, _)) = pipelines::enumerate_arguments(call)
        {
            self.allow(iterable);
        }
    }

    fn allow(&mut self, expr: &ast::Expr) -> bool {
        if matches!(expr, ast::Expr::Name(name) if name.id == self.parameter) {
            self.allowed.insert(expr.range());
            true
        } else {
            false
        }
    }
}

impl<'ast> Visitor<'ast> for Reads<'_, 'ast> {
    fn visit_stmt(&mut self, stmt: &'ast ast::Stmt) {
        if let ast::Stmt::FunctionDef(nested) = stmt
            && !comprehensions::function_reads(nested).contains(self.parameter)
        {
            // Defaults belong to the enclosing scope even when the body
            // binds its own local with the outer parameter's spelling.
            self.visit_parameters(&nested.parameters);
            return;
        }
        if matches!(stmt, ast::Stmt::FunctionDef(_) | ast::Stmt::ClassDef(_)) {
            // The enclosing set of free reads is not a proof about local
            // bindings inside a nested body with a captured parameter.
            let outer = self.constructors.take();
            walk_stmt(self, stmt);
            self.constructors = outer;
            return;
        }
        match stmt {
            ast::Stmt::For(loop_) => {
                self.allow(&loop_.iter);
            }
            ast::Stmt::Assign(assign)
                if matches!(self.access, Access::Sequence)
                    && let [target] = assign.targets.as_slice()
                    && let ast::Expr::Call(call) = &*assign.value
                    && self.graph.reads_builtin(self.module, &call.func, "tuple")
                    && call.arguments.keywords.is_empty()
                    && matches!(call.arguments.args.as_ref(), [ast::Expr::Generator(_)])
                    && self.allow(target) =>
            {
                // Do not skip the RHS or subsequent uses. Assignment must
                // still check the new tuple against the declared item type.
                self.tuple_store = true;
            }
            ast::Stmt::Assign(assign)
                if matches!(self.access, Access::TuplePack)
                    && let [target] = assign.targets.as_slice()
                    && assign.value.is_tuple_expr()
                    && self.allow(target) =>
            {
                // A new tuple replaces the local binding. Keep the original
                // pack owned too, even when the caller spreads a tuple.
                // Normal assignment checks the replacement's element layout.
                self.tuple_reads = false;
            }
            ast::Stmt::While(s) => self.condition(&s.test),
            ast::Stmt::Assert(s) => self.condition(&s.test),
            ast::Stmt::If(s) => {
                self.condition(&s.test);
                for test in s
                    .elif_else_clauses
                    .iter()
                    .filter_map(|clause| clause.test.as_ref())
                {
                    self.condition(test);
                }
            }
            ast::Stmt::Match(s) => {
                for guard in s.cases.iter().filter_map(|case| case.guard.as_ref()) {
                    self.condition(guard);
                }
            }
            _ => {}
        }
        walk_stmt(self, stmt);
    }

    fn visit_comprehension(&mut self, clause: &'ast ast::Comprehension) {
        self.allow(&clause.iter);
        for test in &clause.ifs {
            self.condition(test);
        }
        walk_comprehension(self, clause);
    }

    fn visit_f_string(&mut self, string: &'ast ast::FString) {
        if matches!(self.access, Access::Sequence) {
            for element in &string.elements {
                if let ast::InterpolatedStringElement::Interpolation(field) = element
                    && (field.conversion == ast::ConversionFlag::Repr
                        || field.conversion == ast::ConversionFlag::None
                            && field.debug_text.is_some()
                            && field.format_spec.is_none())
                {
                    self.allow(&field.expression);
                }
            }
        }
        ruff_python_ast::visitor::walk_f_string(self, string);
    }

    fn visit_expr(&mut self, expr: &'ast ast::Expr) {
        if let Some(plan) = imre_ast::comprehension::Plan::from_expr(expr) {
            self.allow_enumerate(plan.outer);
        }
        if let Some(plan) = imre_ast::comprehension::Plan::from_expr(expr)
            && plan.binds_name(self.parameter)
        {
            self.allow(plan.outer);
            self.visit_expr(plan.outer);
            return;
        }
        if let ast::Expr::Lambda(lambda) = expr
            && !function_scope::expression_reads(expr).contains(self.parameter)
        {
            if let Some(parameters) = &lambda.parameters {
                self.visit_parameters(parameters);
            }
            return;
        }
        if expr.is_lambda_expr() || imre_ast::comprehension::Plan::from_expr(expr).is_some() {
            let outer = self.constructors.take();
            walk_expr(self, expr);
            self.constructors = outer;
            return;
        }
        if let ast::Expr::Call(call) = expr {
            // Expansion passes the elements, never the sequence owner.
            // The actual binder checks the target and snapshots mutable
            // operands at the same point as other starred arguments.
            if matches!(self.access, Access::Sequence | Access::DefaultSequence) {
                for arg in &call.arguments.args {
                    if let ast::Expr::Starred(spread) = arg {
                        self.allow(&spread.value);
                    }
                }
            }
            match self.access {
                Access::Sequence => {
                    self.allow_enumerate(expr);
                    self.allow_constructor(call);
                    self.allow_iteration_arguments(call);
                }
                Access::DefaultSequence => self.allow_iteration_arguments(call),
                _ => {}
            }
        }
        match expr {
            ast::Expr::If(s) => self.condition(&s.test),
            ast::Expr::UnaryOp(s) if s.op == ast::UnaryOp::Not => self.condition(&s.operand),
            ast::Expr::Call(call)
                if !matches!(self.access, Access::DefaultSequence)
                    && self.graph.reads_builtin(self.module, &call.func, "bool")
                    && let [arg] = call.arguments.args.as_ref() =>
            {
                self.condition(arg);
            }
            ast::Expr::BinOp(binary) if self.pack() && binary.op == ast::Operator::Mod => {
                self.allow(&binary.right);
            }
            ast::Expr::Call(call)
                if matches!(self.access, Access::TuplePack)
                    && matches!(&*call.func, ast::Expr::Attribute(a)
                        if a.attr.as_str() == "join" && a.value.is_string_literal_expr())
                    && call.arguments.keywords.is_empty()
                    && let [arg] = call.arguments.args.as_ref() =>
            {
                self.allow(arg);
            }
            ast::Expr::Starred(star) if self.pack() && star.ctx == ast::ExprContext::Load => {
                self.allow(&star.value);
            }
            ast::Expr::Name(name)
                if name.id == self.parameter && !self.allowed.remove(&expr.range()) =>
            {
                self.invalid.get_or_insert(expr);
            }
            ast::Expr::Subscript(subscript)
                if subscript.ctx == ast::ExprContext::Load
                    && matches!(self.access, Access::TuplePack)
                    && !subscript.slice.is_slice_expr() =>
            {
                self.allow(&subscript.value);
            }
            ast::Expr::Subscript(subscript)
                if subscript.ctx == ast::ExprContext::Load
                    && matches!(self.access, Access::Sequence) =>
            {
                if self.allow(&subscript.value) && self.tuple_reads {
                    // An integer read returns the declared item. A slice exposes the container.
                    self.tuple_reads = self
                        .graph
                        .session
                        .operand_types(self.module)
                        .scalar_type(&subscript.slice)
                        == Some(Type::Int);
                }
            }
            ast::Expr::Call(call)
                if matches!(self.access, Access::Sequence)
                    && let ast::Expr::Attribute(method) = &*call.func
                    && method.attr.as_str() == "format"
                    && (method.value.is_string_literal_expr()
                        || self
                            .graph
                            .session
                            .operand_types(self.module)
                            .scalar_type(&method.value)
                            == Some(Type::Str)
                        || matches!(&*method.value, ast::Expr::Call(template)
                            if matches!(self.graph.resolve(self.module, &template.func),
                                Some(Binding::Intrinsic(Intrinsic::Named("gettext.gettext" | "gettext.ngettext")))))) =>
            {
                // A sealed string receiver cannot retain or mutate a named
                // formatting argument. Its representation must still show
                // the actual list or tuple supplied by the caller.
                for keyword in &call.arguments.keywords {
                    if keyword.arg.is_some() {
                        self.allow(&keyword.value);
                    }
                }
            }
            ast::Expr::Call(call)
                if matches!(self.access, Access::Sequence)
                    && let ast::Expr::Attribute(method) = &*call.func
                    && method.attr.as_str() == "index"
                    && call.arguments.args.len() == 1
                    && fixed_positional_arguments(call)
                    && self.allow(&method.value) =>
            {
                // This lookup uses list.index's missing-item exception text.
                self.tuple_reads = false;
            }
            ast::Expr::Call(call)
                if matches!(self.access, Access::Sequence)
                    && (self.graph.reads_builtin(self.module, &call.func, "sorted")
                        || (call.arguments.keywords.is_empty()
                            && ["set", "tuple", "list", "repr"].iter().any(|&name| {
                                self.constructors
                                    .as_ref()
                                    .is_some_and(|(_, free)| free.contains(name))
                                    && self.graph.reads_builtin(self.module, &call.func, name)
                            })))
                    && let [input] = call.arguments.args.as_ref() =>
            {
                self.allow(input);
            }
            ast::Expr::Call(call)
                if self.graph.resolve(self.module, &call.func)
                    == Some(Binding::Intrinsic(Intrinsic::Ndiff)) =>
            {
                for arg in &call.arguments.args {
                    if self.allow(arg) {
                        self.tuple_reads = false;
                    }
                }
            }
            ast::Expr::Call(call)
                if self.graph.reads_builtin(self.module, &call.func, "len")
                    && let [arg] = call.arguments.args.as_ref()
                    && self.allow(arg) =>
            {
                self.tuple_reads &= !self.graph.mutable_builtin_len;
            }
            ast::Expr::Call(call)
                if self.graph.reads_builtin(self.module, &call.func, "map")
                    && let [convert, arg] = call.arguments.args.as_ref()
                    && self.graph.reads_builtin(self.module, convert, "str")
                    && self.allow(arg) =>
            {
                self.tuple_reads = false;
            }
            ast::Expr::Compare(compare)
                if matches!(self.access, Access::TuplePack | Access::Sequence)
                    && matches!(compare.ops.as_ref(), [ast::CmpOp::Is | ast::CmpOp::IsNot]) =>
            {
                for operand in &compare.operands {
                    if self.allow(operand) && matches!(self.access, Access::TuplePack) {
                        self.tuple_reads = false;
                    }
                }
            }
            ast::Expr::Call(call) if matches!(self.access, Access::TuplePack) => {
                // Passing the pack as one argument exposes its identity.
                // Starred arguments still only observe its elements.
                for arg in &call.arguments.args {
                    if self.allow(arg) {
                        self.tuple_reads = false;
                    }
                }
                for keyword in &call.arguments.keywords {
                    if keyword.arg.is_some() && self.allow(&keyword.value) {
                        self.tuple_reads = false;
                    }
                }
            }
            _ => {}
        }
        walk_expr(self, expr);
    }
}

#[cfg(test)]
mod tests {
    use crate::check;

    #[test]
    fn a_local_tuple_binding_cannot_authorize_a_sequence_escape() {
        let src = "from typing import Sequence\ndef mutate(values: list[int]) -> list[int]:\n    values.append(3)\n    return values\ndef use(xs: Sequence[int]) -> list[int]:\n    tuple = mutate\n    return tuple(xs)\n";
        assert!(
            check(src)
                .unwrap_err()
                .contains("a Sequence parameter supports")
        );
    }

    #[test]
    fn a_cast_cannot_hide_a_mutable_constructor_input() {
        let src = "from typing import cast, Sequence\nclass Writer:\n    def __init__(self, data: list[int]):\n        self.data = data\ndef use(values: Sequence[int]) -> Writer:\n    return Writer(cast(Sequence[int], values))\n";
        assert!(
            check(src)
                .unwrap_err()
                .contains("a Sequence parameter supports")
        );
    }

    #[test]
    fn shadowing_still_checks_outer_iterables_and_free_captures() {
        let prefix = "from typing import Sequence\ndef mutate(values: list[int]) -> list[int]:\n    values.append(3)\n    return values\ndef use(xs: Sequence[int]) -> list[int]:\n";
        for body in [
            "    return [xs for xs in mutate(xs)]\n",
            "    def inner() -> list[int]:\n        return mutate(xs)\n    return inner()\n",
        ] {
            assert!(
                check(&format!("{prefix}{body}"))
                    .unwrap_err()
                    .contains("a Sequence parameter supports")
            );
        }
    }
}
