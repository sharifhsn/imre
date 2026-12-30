//! Import-time declarations whose products are only useful when referenced.
//!
//! Construction itself must be proven harmless, including every executed
//! statement of a custom metaclass constructor. Stop at the first unknown
//! operation. A live reference restores the ordinary checked lowering path.

use super::{
    Binding, DefinitionId, Intrinsic, ModuleId, Reachable, SourceGraph, empty_class_item,
    inert_defaults, inert_marker_subclass,
};
use crate::analysis::NameLookup;
use ruff_python_ast as ast;
use ruff_text_size::{Ranged, TextSize};
use std::collections::HashMap;
use std::ops::Range;

pub(super) struct Group {
    pub(super) module: ModuleId,
    pub(super) statements: Range<usize>,
    owners: Vec<DefinitionId>,
    product: Option<DefinitionId>,
}

impl Group {
    pub(super) fn observed(&self, roots: &Reachable) -> bool {
        self.product
            .is_some_and(|id| roots.value_reads.contains(&id))
            || self.owners.iter().any(|id| roots.definitions.contains(id))
    }
}

pub(super) fn defer(graph: &SourceGraph, id: DefinitionId) -> Option<Group> {
    let stmts = graph.modules[id.module].parsed.suite();
    match &stmts[id.statement] {
        ast::Stmt::Assign(assign) if assign.value.is_call_expr() => factory(graph, id, assign),
        ast::Stmt::For(loop_) => class_docs(graph, id, loop_),
        _ => None,
    }
}

fn text(expr: &ast::Expr) -> Option<&str> {
    Some(expr.as_string_literal_expr()?.value.to_str())
}

fn named(expr: &ast::Expr, name: &str) -> bool {
    expr.as_name_expr().is_some_and(|n| n.id == name)
}

/// A docstring template can only substitute a class name. Format specs,
/// conversions, traversal and unmatched braces all need ordinary checking.
fn doc_template(expr: &ast::Expr, target: &str) -> Option<()> {
    let call = expr.as_call_expr()?;
    let method = call.func.as_attribute_expr()?;
    let [kw] = call.arguments.keywords.as_ref() else {
        return None;
    };
    let attr = kw.value.as_attribute_expr()?;
    if method.attr.as_str() != "format"
        || !call.arguments.args.is_empty()
        || attr.attr.as_str() != "__name__"
        || !named(&attr.value, target)
    {
        return None;
    }
    let key = kw.arg.as_ref()?.as_str();
    let template = text(&method.value)?;
    let literal = template.replace(&format!("{{{key}}}"), "");
    (!literal.contains(['{', '}'])).then_some(())
}

/// The temporary belongs only to this nonempty loop and is deleted before
/// any other statement can observe it. No metaclass overrides the writes.
fn class_docs(graph: &SourceGraph, id: DefinitionId, loop_: &ast::StmtFor) -> Option<Group> {
    let source = &graph.modules[id.module];
    let target = loop_.target.as_name_expr()?.id.as_str();
    let items = &loop_.iter.as_tuple_expr()?.elts;
    let [ast::Stmt::Assign(assign)] = loop_.body.as_slice() else {
        return None;
    };
    let [ast::Expr::Attribute(doc)] = assign.targets.as_slice() else {
        return None;
    };
    let del = source
        .parsed
        .suite()
        .get(id.statement + 1)?
        .as_delete_stmt()?;
    if loop_.is_async
        || !loop_.orelse.is_empty()
        || items.is_empty()
        || target.starts_with("__")
        || source.bindings.contains_key(target)
        || !graph.session.import_precedes_stores(
            id.module,
            target,
            loop_.start(),
            &source.type_guards,
        )
        || doc.attr.as_str() != "__doc__"
        || !named(&doc.value, target)
        || !matches!(del.targets.as_slice(), [value] if named(value, target))
    {
        return None;
    }
    doc_template(&assign.value, target)?;
    let mut owners = Vec::new();
    for item in items {
        let Binding::Definition(owner) = graph.resolve(id.module, item)? else {
            return None;
        };
        if owner.module != id.module || owner.statement >= id.statement {
            return None;
        }
        let class = source.parsed.suite()[owner.statement].as_class_def_stmt()?;
        if !named(item, class.name.as_str()) || !inert_marker_subclass(graph, id.module, class) {
            return None;
        }
        owners.push(owner);
    }
    Some(Group {
        module: id.module,
        statements: id.statement..id.statement + 2,
        owners,
        product: None,
    })
}

/// Only earlier, unwrapped local functions have a known descriptor.
fn function_before<'a>(
    graph: &'a SourceGraph,
    module: ModuleId,
    expr: &ast::Expr,
    before: TextSize,
) -> Option<&'a ast::StmtFunctionDef> {
    let Binding::Definition(id) = graph.resolve(module, expr)? else {
        return None;
    };
    if id.module != module {
        return None;
    }
    let f = graph.modules[module].parsed.suite()[id.statement].as_function_def_stmt()?;
    (f.end() <= before
        && named(expr, f.name.as_str())
        && f.decorator_list.is_empty()
        && f.type_params.is_none()
        && !f.is_async)
        .then_some(f)
}

/// The body of __new__ runs when this metaclass is called, never when it
/// is declared. A separate proof below checks the actual call.
pub(super) fn factory_method<'a>(
    graph: &SourceGraph,
    module: ModuleId,
    class: &'a ast::StmtClassDef,
) -> Option<&'a ast::StmtFunctionDef> {
    let args = class.arguments.as_ref()?;
    let [base] = args.args.as_ref() else {
        return None;
    };
    if !args.keywords.is_empty()
        || !class.decorator_list.is_empty()
        || class.type_params.is_some()
        || !graph.reads_builtin(module, base, "type")
        || !graph
            .session
            .is_known_class(module, base, ty_python_semantic::types::KnownClass::Type)
    {
        return None;
    }
    let mut ctor = None;
    for stmt in &class.body {
        match stmt {
            _ if empty_class_item(stmt) => {}
            ast::Stmt::FunctionDef(f)
                if f.name.as_str() == "__new__"
                    && ctor.is_none()
                    && f.decorator_list.is_empty()
                    && f.type_params.is_none()
                    && inert_defaults(&f.parameters) =>
            {
                ctor = Some(f)
            }
            ast::Stmt::Assign(a)
                if a.targets
                    .iter()
                    .all(|t| named(t, "__instancecheck__") || named(t, "__subclasscheck__")) =>
            {
                function_before(graph, module, &a.value, class.start())?;
            }
            _ => return None,
        }
    }
    ctor
}

fn dict_base(graph: &SourceGraph, module: ModuleId, expr: &ast::Expr) -> bool {
    matches!(expr, ast::Expr::Tuple(t) if matches!(t.elts.as_slice(), [base]
        if graph.reads_builtin(module, base, "dict")))
}

fn factory(graph: &SourceGraph, id: DefinitionId, a: &ast::StmtAssign) -> Option<Group> {
    let source = &graph.modules[id.module];
    let [ast::Expr::Name(target)] = a.targets.as_slice() else {
        return None;
    };
    let call = a.value.as_call_expr()?;
    let [name, bases, ast::Expr::Dict(ns)] = call.arguments.args.as_ref() else {
        return None;
    };
    let name = text(name)?;
    if name != target.id.as_str()
        || name.starts_with("__")
        || !call.arguments.keywords.is_empty()
        || !ns.items.is_empty()
        || !dict_base(graph, id.module, bases)
        || source.bindings.get(name) != Some(&Binding::Value(id))
        || source.rebound_values.contains(&id.statement)
        || !graph
            .session
            .import_precedes_stores(id.module, name, a.start(), &source.type_guards)
    {
        return None;
    }
    let Binding::Definition(meta) = graph.resolve(id.module, &call.func)? else {
        return None;
    };
    if meta.module != id.module || meta.statement >= id.statement {
        return None;
    }
    let class = source.parsed.suite()[meta.statement].as_class_def_stmt()?;
    if !named(&call.func, class.name.as_str()) {
        return None;
    }
    let ctor = factory_method(graph, id.module, class)?;
    let mut proof = Proof {
        graph,
        meta,
        name,
        before: a.start(),
        locals: HashMap::new(),
        created: false,
        has_total: false,
        remaining: 256,
    };
    proof.construct(ctor)?;
    let mut end = id.statement + 1;
    while let Some(ast::Stmt::Assign(store)) = source.parsed.suite().get(end) {
        let [ast::Expr::Attribute(attr)] = store.targets.as_slice() else {
            break;
        };
        if !named(&attr.value, name)
            || !match attr.attr.as_str() {
                "__doc__" => text(&store.value).is_some(),
                "__module__" => {
                    // Loader globals are separate from implicit builtin names.
                    named(&store.value, "__name__")
                        && !source.bindings.contains_key("__name__")
                        && graph.session.import_precedes_stores(
                            id.module,
                            "__name__",
                            store.start(),
                            &source.type_guards,
                        )
                }
                _ => false,
            }
        {
            break;
        }
        end += 1;
    }
    Some(Group {
        module: id.module,
        statements: id.statement..end,
        owners: vec![meta],
        product: Some(id),
    })
}

/// These are facts about fresh objects, never runtime representations.
/// There is one private namespace, one fresh class, and one builtin base.
/// The only allowed dict mutation besides inserting __new__ is an empty
/// update. Copies of an empty mapping therefore remain empty.
#[derive(Clone, Copy, PartialEq)]
enum Known<'a> {
    Metaclass,
    Text(&'a str),
    Bool(bool),
    Bases,
    DictType,
    Namespace,
    Function,
    Class,
    EmptyMapping,
    EmptyItems,
    None,
}

struct Proof<'a> {
    graph: &'a SourceGraph,
    meta: DefinitionId,
    name: &'a str,
    before: TextSize,
    locals: HashMap<&'a str, Known<'a>>,
    created: bool,
    has_total: bool,
    remaining: usize,
}

impl<'a> Proof<'a> {
    fn construct(&mut self, f: &'a ast::StmtFunctionDef) -> Option<()> {
        let params = &f.parameters;
        if f.is_async
            || self
                .graph
                .session
                .is_generator_definition(self.meta.module, f)
            || params.vararg.is_some()
            || params.kwarg.is_some()
            || params.args.len() + params.posonlyargs.len() < 4
            || has_external_writes(&f.body)
        {
            return None;
        }
        let args = [
            Known::Metaclass,
            Known::Text(self.name),
            Known::Bases,
            Known::Namespace,
        ];
        for (i, p) in params.iter_non_variadic_params().enumerate() {
            let value = if let Some(arg) = args.get(i) {
                *arg
            } else {
                match p.default.as_deref()? {
                    ast::Expr::BooleanLiteral(b) => Known::Bool(b.value),
                    ast::Expr::NoneLiteral(_) => Known::None,
                    _ => return None,
                }
            };
            self.locals.insert(p.name().as_str(), value);
        }
        let (last, body) = f.body.split_last()?;
        self.block(body)?;
        (self.expr(last.as_return_stmt()?.value.as_deref()?)? == Known::Class).then_some(())
    }

    fn block(&mut self, body: &'a [ast::Stmt]) -> Option<()> {
        for stmt in body {
            self.remaining = self.remaining.checked_sub(1)?;
            match stmt {
                ast::Stmt::Pass(_) => {}
                ast::Stmt::Assign(assign) => {
                    let [target] = assign.targets.as_slice() else {
                        return None;
                    };
                    let value = self.expr(&assign.value)?;
                    match target {
                        ast::Expr::Name(n) => {
                            self.locals.insert(n.id.as_str(), value);
                        }
                        ast::Expr::Subscript(sub)
                            if text(&sub.slice) == Some("__new__")
                                && value == Known::Function
                                && self.expr(&sub.value)? == Known::Namespace => {}
                        ast::Expr::Attribute(attr) if self.expr(&attr.value)? == Known::Class => {
                            match (attr.attr.as_str(), value) {
                                ("__annotations__", Known::EmptyMapping) => {}
                                ("__total__", Known::Bool(_)) => self.has_total = true,
                                _ => return None,
                            }
                        }
                        _ => return None,
                    }
                }
                ast::Stmt::If(branch) => {
                    if self.condition(&branch.test)? {
                        self.block(&branch.body)?;
                    } else if let Some(other) = branch.elif_else_clauses.first() {
                        if other.test.is_some() || branch.elif_else_clauses.len() != 1 {
                            return None;
                        }
                        self.block(&other.body)?;
                    }
                }
                ast::Stmt::For(loop_)
                    if !loop_.is_async
                        && loop_.orelse.is_empty()
                        && self.expr(&loop_.iter)? == Known::Bases =>
                {
                    let name = loop_.target.as_name_expr()?.id.as_str();
                    self.locals.insert(name, Known::DictType);
                    self.block(&loop_.body)?;
                }
                ast::Stmt::Expr(e) => {
                    self.expr(&e.value)?;
                }
                _ => return None,
            }
        }
        Some(())
    }

    fn builtin(&self, expr: &ast::Expr, name: &str) -> bool {
        self.graph.reads_builtin(self.meta.module, expr, name)
    }

    fn condition(&mut self, expr: &'a ast::Expr) -> Option<bool> {
        match self.expr(expr)? {
            Known::Bool(value) => Some(value),
            _ => None,
        }
    }

    fn expr(&mut self, expr: &'a ast::Expr) -> Option<Known<'a>> {
        self.remaining = self.remaining.checked_sub(1)?;
        let module = self.meta.module;
        match expr {
            ast::Expr::Name(n) => {
                if self.graph.name_lookup(module, expr, n.id.as_str()) == Some(NameLookup::Slot) {
                    return self.locals.get(n.id.as_str()).copied();
                }
                if self.graph.resolve(module, expr) == Some(Binding::Definition(self.meta)) {
                    return Some(Known::Metaclass);
                }
                function_before(self.graph, module, expr, self.before)?;
                Some(Known::Function)
            }
            ast::Expr::StringLiteral(s) => Some(Known::Text(s.value.to_str())),
            ast::Expr::BooleanLiteral(b) => Some(Known::Bool(b.value)),
            ast::Expr::NoneLiteral(_) => Some(Known::None),
            ast::Expr::Tuple(_) if dict_base(self.graph, module, expr) => Some(Known::Bases),
            ast::Expr::Dict(d) if d.items.is_empty() => Some(Known::EmptyMapping),
            ast::Expr::If(branch) => {
                if self.condition(&branch.test)? {
                    self.expr(&branch.body)
                } else {
                    self.expr(&branch.orelse)
                }
            }
            ast::Expr::UnaryOp(op) if op.op == ast::UnaryOp::Not => {
                Some(Known::Bool(!self.condition(&op.operand)?))
            }
            ast::Expr::Compare(c) => {
                let [left, right] = c.operands.as_ref() else {
                    return None;
                };
                let [op] = c.ops.as_ref() else {
                    return None;
                };
                let Known::Text(key) = self.expr(left)? else {
                    return None;
                };
                match op {
                    ast::CmpOp::Eq | ast::CmpOp::NotEq => {
                        let Known::Text(other) = self.expr(right)? else {
                            return None;
                        };
                        Some(Known::Bool((key == other) == (*op == ast::CmpOp::Eq)))
                    }
                    ast::CmpOp::In | ast::CmpOp::NotIn => {
                        // The loader verified that this assignment is the first
                        // binding of its target. No dictionary escapes this proof.
                        let fresh_global = matches!(right,ast::Expr::Call(globals)
                            if self.builtin(&globals.func, "globals")
                            && globals.arguments.is_empty() && key == self.name);
                        if fresh_global
                            || key == "__annotations__" && self.expr(right)? == Known::Namespace
                        {
                            return Some(Known::Bool(*op == ast::CmpOp::NotIn));
                        }
                        None
                    }
                    _ => None,
                }
            }
            ast::Expr::Call(call) if call.arguments.keywords.is_empty() => self.call(call),
            ast::Expr::DictComp(comp)
                if matches!(comp.generators.as_ref(),[clause]
                if !clause.is_async && self.expr(&clause.iter)? == Known::EmptyItems) =>
            {
                // Neither the target, filters nor the body run for an empty iterator.
                Some(Known::EmptyMapping)
            }
            _ => None,
        }
    }

    fn call(&mut self, call: &'a ast::ExprCall) -> Option<Known<'a>> {
        let module = self.meta.module;
        let args = call.arguments.args.as_ref();
        if self.builtin(&call.func, "hasattr") {
            let [owner, key] = args else {
                return None;
            };
            return (self.expr(owner)? == Known::Class && text(key) == Some("__total__"))
                .then_some(Known::Bool(self.has_total));
        }
        if let Some(method) = call.func.as_attribute_expr() {
            match (method.attr.as_str(), args) {
                ("__new__", [owner, name, bases, ns]) if !self.created => {
                    let base = &method.value;
                    if !self.builtin(base, "type") {
                        let parent = base.as_call_expr()?;
                        if !self.builtin(&parent.func, "super")
                            || !parent.arguments.keywords.is_empty()
                            || !matches!(parent.arguments.args.as_ref(), [ty,cls]
                                if self.expr(ty)? == Known::Metaclass && self.expr(cls)? == Known::Metaclass)
                        {
                            return None;
                        }
                    }
                    if self.expr(owner)? != Known::Metaclass
                        || self.expr(name)? != Known::Text(self.name)
                        || self.expr(bases)? != Known::Bases
                        || self.expr(ns)? != Known::Namespace
                    {
                        return None;
                    }
                    self.created = true;
                    return Some(Known::Class);
                }
                ("items", []) if self.expr(&method.value)? == Known::EmptyMapping => {
                    return Some(Known::EmptyItems);
                }
                ("update", [other])
                    if self.expr(&method.value)? == Known::EmptyMapping
                        && self.expr(other)? == Known::EmptyMapping =>
                {
                    return Some(Known::None);
                }
                _ => return None,
            }
        }
        let [arg] = args else {
            return None;
        };
        let f = function_before(self.graph, module, &call.func, self.before)?;
        if matches!(self.expr(arg)?, Known::Class | Known::DictType)
            && annotations_reader(self.graph, module, f)
        {
            return Some(Known::EmptyMapping);
        }
        None
    }
}

/// A version guard can select a local import and a direct read of the
/// fresh class's annotations. The binding must be the actual stdlib member.
fn annotations_reader(graph: &SourceGraph, module: ModuleId, f: &ast::StmtFunctionDef) -> bool {
    let p = &f.parameters;
    if p.len() != 1
        || p.args.len() + p.posonlyargs.len() != 1
        || graph.session.is_generator_definition(module, f)
        || has_external_writes(&f.body)
    {
        return false;
    }
    let Some(param) = p.iter_non_variadic_params().next() else {
        return false;
    };
    let body = match f.body.first() {
        Some(ast::Stmt::If(branch)) if graph.version_pair(module, &branch.test) == Some(true) => {
            // A resolved global in a deferred function may still be unbound
            // when its caller runs during module initialization.
            let Some(ast::Expr::Attribute(version)) = branch
                .test
                .as_compare_expr()
                .and_then(|c| c.operands.first())
            else {
                return false;
            };
            if !graph.modules[module].parsed.suite().iter().take_while(|stmt| stmt.end() <= f.start())
                .any(|stmt| matches!(stmt, ast::Stmt::Import(import) if !import.is_lazy
                    && import.names.iter().any(|alias| alias.name.as_str() == "sys"
                        && named(&version.value, alias.asname.as_ref().unwrap_or(&alias.name).as_str()))))
            { return false; }
            branch.body.as_slice()
        }
        _ => f.body.as_slice(),
    };
    let [import @ ast::Stmt::Import(_), ast::Stmt::Return(ret)] = body else {
        return false;
    };
    let Some(ast::Expr::Call(call)) = ret.value.as_deref() else {
        return false;
    };
    graph.modules[module]
        .static_import_target(import)
        .is_some_and(|alias| alias != param.name().as_str())
        && graph.resolve(module, &call.func) == Some(Binding::Intrinsic(Intrinsic::GetAnnotations))
        && call.arguments.keywords.is_empty()
        && matches!(call.arguments.args.as_ref(), [owner] if named(owner,param.name().as_str()))
}

/// A scope directive in an untaken arm can change where a store goes.
fn has_external_writes(body: &[ast::Stmt]) -> bool {
    use ruff_python_ast::visitor::{Visitor, walk_stmt};
    struct Scan(bool);
    impl<'a> Visitor<'a> for Scan {
        fn visit_stmt(&mut self, stmt: &'a ast::Stmt) {
            if matches!(stmt, ast::Stmt::Global(_) | ast::Stmt::Nonlocal(_)) {
                self.0 = true;
            } else if !self.0 {
                walk_stmt(self, stmt);
            }
        }
    }
    let mut scan = Scan(false);
    scan.visit_body(body);
    scan.0
}
