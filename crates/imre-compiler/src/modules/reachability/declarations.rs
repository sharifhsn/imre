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
    match stmts.at(id.statement).classify() {
        ast::StmtKind::Assign(assign) if assign.value().is_call_expr() => {
            factory(graph, id, assign)
        }
        ast::StmtKind::For(loop_) => class_docs(graph, id, loop_),
        _ => None,
    }
}

fn text(expr: ast::Expr<'_>) -> Option<&str> {
    Some(expr.as_string_literal_expr()?.value().to_str())
}

fn named(expr: ast::Expr<'_>, name: &str) -> bool {
    expr.as_name_expr().is_some_and(|n| n.id() == name)
}

/// A docstring template can only substitute a class name. Format specs,
/// conversions, traversal and unmatched braces all need ordinary checking.
fn doc_template(expr: ast::Expr<'_>, target: &str) -> Option<()> {
    let call = expr.as_call_expr()?;
    let method = call.func().as_attribute_expr()?;
    let [kw] = call.arguments().keywords().as_array()?;
    let attr = kw.value().as_attribute_expr()?;
    if method.attr().as_str() != "format"
        || !call.arguments().args().is_empty()
        || attr.attr().as_str() != "__name__"
        || !named(attr.value(), target)
    {
        return None;
    }
    let key = kw.arg().as_ref()?.as_str();
    let template = text(method.value())?;
    let literal = template.replace(&format!("{{{key}}}"), "");
    (!literal.contains(['{', '}'])).then_some(())
}

/// The temporary belongs only to this nonempty loop and is deleted before
/// any other statement can observe it. No metaclass overrides the writes.
fn class_docs(graph: &SourceGraph, id: DefinitionId, loop_: ast::StmtFor<'_>) -> Option<Group> {
    let source = &graph.modules[id.module];
    let target = loop_.target().as_name_expr()?.id();
    let items = loop_.iter().as_tuple_expr()?.elts();
    let Some([ast::StmtKind::Assign(assign)]) = loop_
        .body()
        .as_array()
        .map(|nodes| nodes.map(|node| node.classify()))
    else {
        return None;
    };
    let Some([ast::ExprKind::Attribute(doc)]) = assign
        .targets()
        .as_array()
        .map(|nodes| nodes.map(|node| node.classify()))
    else {
        return None;
    };
    let del = source
        .parsed
        .suite()
        .get(id.statement + 1)?
        .as_delete_stmt()?;
    if loop_.is_async()
        || !loop_.orelse().is_empty()
        || items.is_empty()
        || target.starts_with("__")
        || source.bindings.contains_key(target)
        || !graph.session.import_precedes_stores(
            id.module,
            target,
            loop_.start(),
            &source.type_guards,
        )
        || doc.attr().as_str() != "__doc__"
        || !named(doc.value(), target)
        || !matches!(del.targets().as_array(), Some([value]) if named(value, target))
    {
        return None;
    }
    doc_template(assign.value(), target)?;
    let mut owners = Vec::new();
    for item in items {
        let Binding::Definition(owner) = graph.resolve(id.module, item)? else {
            return None;
        };
        if owner.module != id.module || owner.statement >= id.statement {
            return None;
        }
        let class = source
            .parsed
            .suite()
            .at(owner.statement)
            .as_class_def_stmt()?;
        if !named(item, class.name().as_str()) || !inert_marker_subclass(graph, id.module, class) {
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
    expr: ast::Expr<'_>,
    before: TextSize,
) -> Option<ast::StmtFunctionDef<'a>> {
    let Binding::Definition(id) = graph.resolve(module, expr)? else {
        return None;
    };
    if id.module != module {
        return None;
    }
    let f = graph.modules[module]
        .parsed
        .suite()
        .at(id.statement)
        .as_function_def_stmt()?;
    (f.end() <= before
        && named(expr, f.name().as_str())
        && f.decorator_list().is_empty()
        && f.type_params().is_none()
        && !f.is_async())
    .then_some(f)
}

/// The body of __new__ runs when this metaclass is called, never when it
/// is declared. A separate proof below checks the actual call.
pub(super) fn factory_method<'a>(
    graph: &SourceGraph,
    module: ModuleId,
    class: ast::StmtClassDef<'a>,
) -> Option<ast::StmtFunctionDef<'a>> {
    let args = class.arguments()?;
    let [base] = args.args().as_array()?;
    if !args.keywords().is_empty()
        || !class.decorator_list().is_empty()
        || class.type_params().is_some()
        || !graph.reads_builtin(module, base, "type")
        || !graph
            .session
            .is_known_class(module, base, ty_python_semantic::types::KnownClass::Type)
    {
        return None;
    }
    let mut ctor = None;
    for stmt in class.body() {
        match stmt.classify() {
            _ if empty_class_item(stmt) => {}
            ast::StmtKind::FunctionDef(f)
                if f.name().as_str() == "__new__"
                    && ctor.is_none()
                    && f.decorator_list().is_empty()
                    && f.type_params().is_none()
                    && inert_defaults(f.parameters()) =>
            {
                ctor = Some(f)
            }
            ast::StmtKind::Assign(a)
                if a.targets()
                    .iter()
                    .all(|t| named(t, "__instancecheck__") || named(t, "__subclasscheck__")) =>
            {
                function_before(graph, module, a.value(), class.start())?;
            }
            _ => return None,
        }
    }
    ctor
}

fn dict_base(graph: &SourceGraph, module: ModuleId, expr: ast::Expr<'_>) -> bool {
    matches!(expr.classify(), ast::ExprKind::Tuple(t) if matches!(t.elts().as_array(), Some([base])
        if graph.reads_builtin(module, base, "dict")))
}

fn factory(graph: &SourceGraph, id: DefinitionId, a: ast::StmtAssign<'_>) -> Option<Group> {
    let source = &graph.modules[id.module];
    let Some([ast::ExprKind::Name(target)]) = a
        .targets()
        .as_array()
        .map(|nodes| nodes.map(|node| node.classify()))
    else {
        return None;
    };
    let call = a.value().as_call_expr()?;
    let Some((name, bases, ast::ExprKind::Dict(ns))) = call
        .arguments()
        .args()
        .as_array()
        .map(|[node0, node1, node2]| (node0, node1, node2.classify()))
    else {
        return None;
    };
    let name = text(name)?;
    if name != target.id()
        || name.starts_with("__")
        || !call.arguments().keywords().is_empty()
        || !ns.items().is_empty()
        || !dict_base(graph, id.module, bases)
        || source.bindings.get(name) != Some(&Binding::Value(id))
        || source.rebound_values.contains(&id.statement)
        || !graph
            .session
            .import_precedes_stores(id.module, name, a.start(), &source.type_guards)
    {
        return None;
    }
    let Binding::Definition(meta) = graph.resolve(id.module, call.func())? else {
        return None;
    };
    if meta.module != id.module || meta.statement >= id.statement {
        return None;
    }
    let class = source
        .parsed
        .suite()
        .at(meta.statement)
        .as_class_def_stmt()?;
    if !named(call.func(), class.name().as_str()) {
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
    while let Some(ast::StmtKind::Assign(store)) =
        source.parsed.suite().get(end).map(|node| node.classify())
    {
        let Some([ast::ExprKind::Attribute(attr)]) = store
            .targets()
            .as_array()
            .map(|nodes| nodes.map(|node| node.classify()))
        else {
            break;
        };
        if !named(attr.value(), name)
            || !match attr.attr().as_str() {
                "__doc__" => text(store.value()).is_some(),
                "__module__" => {
                    // Loader globals are separate from implicit builtin names.
                    named(store.value(), "__name__")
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
    fn construct(&mut self, f: ast::StmtFunctionDef<'a>) -> Option<()> {
        let params = &f.parameters();
        if f.is_async()
            || self
                .graph
                .session
                .is_generator_definition(self.meta.module, f)
            || params.first_vararg().is_some()
            || params.last_kwarg().is_some()
            || params.iter_positionals().count() < 4
            || has_external_writes(f.body())
        {
            return None;
        }
        let args = [
            Known::Metaclass,
            Known::Text(self.name),
            Known::Bases,
            Known::Namespace,
        ];
        for (i, p) in params.iter_non_variadic().enumerate() {
            let value = if let Some(arg) = args.get(i) {
                *arg
            } else {
                match (p.default()?).classify() {
                    ast::ExprKind::BooleanLiteral(b) => Known::Bool(b.value()),
                    ast::ExprKind::NoneLiteral(_) => Known::None,
                    _ => return None,
                }
            };
            self.locals.insert(p.name().as_str(), value);
        }
        let (last, body) = f.body().split_last()?;
        self.block(body)?;
        (self.expr(last.as_return_stmt()?.value()?)? == Known::Class).then_some(())
    }

    fn block(&mut self, body: ast::Suite<'a>) -> Option<()> {
        for stmt in body {
            self.remaining = self.remaining.checked_sub(1)?;
            match stmt.classify() {
                ast::StmtKind::Pass(_) => {}
                ast::StmtKind::Assign(assign) => {
                    let [target] = assign.targets().as_array()?;
                    let value = self.expr(assign.value())?;
                    match target.classify() {
                        ast::ExprKind::Name(n) => {
                            self.locals.insert(n.id(), value);
                        }
                        ast::ExprKind::Subscript(sub)
                            if text(sub.slice()) == Some("__new__")
                                && value == Known::Function
                                && self.expr(sub.value())? == Known::Namespace => {}
                        ast::ExprKind::Attribute(attr)
                            if self.expr(attr.value())? == Known::Class =>
                        {
                            match (attr.attr().as_str(), value) {
                                ("__annotations__", Known::EmptyMapping) => {}
                                ("__total__", Known::Bool(_)) => self.has_total = true,
                                _ => return None,
                            }
                        }
                        _ => return None,
                    }
                }
                ast::StmtKind::If(branch) => {
                    if self.condition(branch.test())? {
                        self.block(branch.body())?;
                    } else if let Some(other) = branch.elif_else_clauses().first() {
                        if other.test().is_some() || branch.elif_else_clauses().len() != 1 {
                            return None;
                        }
                        self.block(other.body())?;
                    }
                }
                ast::StmtKind::For(loop_)
                    if !loop_.is_async()
                        && loop_.orelse().is_empty()
                        && self.expr(loop_.iter())? == Known::Bases =>
                {
                    let name = loop_.target().as_name_expr()?.id();
                    self.locals.insert(name, Known::DictType);
                    self.block(loop_.body())?;
                }
                ast::StmtKind::Expr(e) => {
                    self.expr(e.value())?;
                }
                _ => return None,
            }
        }
        Some(())
    }

    fn builtin(&self, expr: ast::Expr<'_>, name: &str) -> bool {
        self.graph.reads_builtin(self.meta.module, expr, name)
    }

    fn condition(&mut self, expr: ast::Expr<'a>) -> Option<bool> {
        match self.expr(expr)? {
            Known::Bool(value) => Some(value),
            _ => None,
        }
    }

    fn expr(&mut self, expr: ast::Expr<'a>) -> Option<Known<'a>> {
        self.remaining = self.remaining.checked_sub(1)?;
        let module = self.meta.module;
        match expr.classify() {
            ast::ExprKind::Name(n) => {
                if self.graph.name_lookup(module, expr, n.id()) == Some(NameLookup::Slot) {
                    return self.locals.get(n.id()).copied();
                }
                if self.graph.resolve(module, expr) == Some(Binding::Definition(self.meta)) {
                    return Some(Known::Metaclass);
                }
                function_before(self.graph, module, expr, self.before)?;
                Some(Known::Function)
            }
            ast::ExprKind::StringLiteral(s) => Some(Known::Text(s.value().to_str())),
            ast::ExprKind::BooleanLiteral(b) => Some(Known::Bool(b.value())),
            ast::ExprKind::NoneLiteral(_) => Some(Known::None),
            ast::ExprKind::Tuple(_) if dict_base(self.graph, module, expr) => Some(Known::Bases),
            ast::ExprKind::Dict(d) if d.items().is_empty() => Some(Known::EmptyMapping),
            ast::ExprKind::If(branch) => {
                if self.condition(branch.test())? {
                    self.expr(branch.body())
                } else {
                    self.expr(branch.orelse())
                }
            }
            ast::ExprKind::UnaryOp(op) if op.op() == ast::UnaryOp::Not => {
                Some(Known::Bool(!self.condition(op.operand())?))
            }
            ast::ExprKind::Compare(c) => {
                let [left, right] = c.operands().as_array()?;
                let [op] = c.ops().as_array()?;
                let Known::Text(key) = self.expr(left)? else {
                    return None;
                };
                match op {
                    ast::CmpOp::Eq | ast::CmpOp::NotEq => {
                        let Known::Text(other) = self.expr(right)? else {
                            return None;
                        };
                        Some(Known::Bool((key == other) == (op == ast::CmpOp::Eq)))
                    }
                    ast::CmpOp::In | ast::CmpOp::NotIn => {
                        // The loader verified that this assignment is the first
                        // binding of its target. No dictionary escapes this proof.
                        let fresh_global = matches!(right.classify(),ast::ExprKind::Call(globals)
                            if self.builtin(globals.func(), "globals")
                            && globals.arguments().is_empty() && key == self.name);
                        if fresh_global
                            || key == "__annotations__" && self.expr(right)? == Known::Namespace
                        {
                            return Some(Known::Bool(op == ast::CmpOp::NotIn));
                        }
                        None
                    }
                    _ => None,
                }
            }
            ast::ExprKind::Call(call) if call.arguments().keywords().is_empty() => self.call(call),
            ast::ExprKind::DictComp(comp)
                if matches!(comp.generators().as_array(),Some([clause])
                if !clause.is_async() && self.expr(clause.iter())? == Known::EmptyItems) =>
            {
                // Neither the target, filters nor the body run for an empty iterator.
                Some(Known::EmptyMapping)
            }
            _ => None,
        }
    }

    fn call(&mut self, call: ast::ExprCall<'a>) -> Option<Known<'a>> {
        let module = self.meta.module;
        let args = call.arguments().args();
        if self.builtin(call.func(), "hasattr") {
            let [owner, key] = args.as_array()?;
            return (self.expr(owner)? == Known::Class && text(key) == Some("__total__"))
                .then_some(Known::Bool(self.has_total));
        }
        if let Some(method) = call.func().as_attribute_expr() {
            match (method.attr().as_str(), args) {
                ("__new__", items0)
                    if let Some([owner, name, bases, ns]) = items0.as_array()
                        && !self.created =>
                {
                    let base = &method.value();
                    if !self.builtin(*base, "type") {
                        let parent = base.as_call_expr()?;
                        if !self.builtin(parent.func(), "super")
                            || !parent.arguments().keywords().is_empty()
                            || !matches!(parent.arguments().args().as_array(), Some([ty,cls])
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
                ("items", items0)
                    if let Some([]) = items0.as_array()
                        && self.expr(method.value())? == Known::EmptyMapping =>
                {
                    return Some(Known::EmptyItems);
                }
                ("update", items0)
                    if let Some([other]) = items0.as_array()
                        && self.expr(method.value())? == Known::EmptyMapping
                        && self.expr(other)? == Known::EmptyMapping =>
                {
                    return Some(Known::None);
                }
                _ => return None,
            }
        }
        let [arg] = args.as_array()?;
        let f = function_before(self.graph, module, call.func(), self.before)?;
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
fn annotations_reader(graph: &SourceGraph, module: ModuleId, f: ast::StmtFunctionDef<'_>) -> bool {
    let p = &f.parameters();
    if p.len() != 1
        || p.iter_positionals().count() != 1
        || graph.session.is_generator_definition(module, f)
        || has_external_writes(f.body())
    {
        return false;
    }
    let Some(param) = p.iter_non_variadic().next() else {
        return false;
    };
    let body = match f.body().first() {
        items0
            if let Some(ast::StmtKind::If(branch)) = items0.map(|node| node.classify())
                && graph.version_pair(module, branch.test()) == Some(true) =>
        {
            // A resolved global in a deferred function may still be unbound
            // when its caller runs during module initialization.
            let Some(ast::ExprKind::Attribute(version)) = branch
                .test()
                .as_compare_expr()
                .and_then(|c| c.operands().first())
                .map(|node| node.classify())
            else {
                return false;
            };
            if !graph.modules[module].parsed.suite().iter().take_while(|stmt| stmt.end() <= f.start())
                .any(|stmt| matches!(stmt.classify(), ast::StmtKind::Import(import) if !import.is_lazy()
                    && import.names().iter().any(|alias| alias.name().as_str() == "sys"
                        && named(version.value(), alias.asname().as_ref().unwrap_or(&alias.name()).as_str()))))
            { return false; }
            branch.body()
        }
        _ => f.body(),
    };
    let Some(
        [
            import @ ast::StmtKind::Import(_),
            ast::StmtKind::Return(ret),
        ],
    ) = body
        .as_array()
        .map(|nodes| nodes.map(|node| node.classify()))
    else {
        return false;
    };
    let Some(ast::ExprKind::Call(call)) = ret.value().map(|node| node.classify()) else {
        return false;
    };
    graph.modules[module]
        .static_import_target(import.view())
        .is_some_and(|alias| alias != param.name().as_str())
        && graph.resolve(module, call.func()) == Some(Binding::Intrinsic(Intrinsic::GetAnnotations))
        && call.arguments().keywords().is_empty()
        && matches!(call.arguments().args().as_array(), Some([owner]) if named(owner,param.name().as_str()))
}

/// A scope directive in an untaken arm can change where a store goes.
fn has_external_writes(body: ast::Suite<'_>) -> bool {
    use ruff_python_ast::visitor::{Visitor, walk_stmt};
    struct Scan(bool);
    impl<'a> Visitor<'a> for Scan {
        fn visit_stmt(&mut self, stmt: ast::Stmt<'a>) {
            if matches!(
                stmt.classify(),
                ast::StmtKind::Global(_) | ast::StmtKind::Nonlocal(_)
            ) {
                self.0 = true;
            } else if !self.0 {
                walk_stmt(self, stmt.classify());
            }
        }
    }
    let mut scan = Scan(false);
    scan.visit_body(body);
    scan.0
}
