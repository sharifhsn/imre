//! Resolve function signatures to native layouts.

mod fields;
mod forwarding;
mod selections;
mod selectors;
mod source_inputs;
mod stream_inputs;
mod stream_tuples;

use std::cell::{Cell, RefCell};
use std::ops::ControlFlow;

use ruff_python_ast::visitor::{Visitor, walk_expr, walk_stmt};

use super::phase::Dependency;
use super::*;

/// A fresh empty list in a returned tuple can adopt a concrete list layout
/// from the same field of another return. Never change the type of an alias.
fn contextualize_empty_lists(
    types: &Types,
    function: ast::StmtFunctionDef<'_>,
    returns: &mut [(Type, TextRange)],
) {
    if returns.iter().all(|&(ty, _)| ty == returns[0].0)
        || !returns.iter().all(|&(ty, _)| types.is_plain_tuple(ty))
    {
        return;
    }
    #[derive(Default)]
    struct Fresh(std::collections::HashSet<(TextRange, usize)>);
    impl<'ast> Visitor<'ast> for Fresh {
        fn visit_stmt(&mut self, stmt: ast::Stmt<'ast>) {
            match stmt.classify() {
                ast::StmtKind::FunctionDef(_) | ast::StmtKind::ClassDef(_) => {}
                ast::StmtKind::Return(ret) => {
                    if let Some(ast::ExprKind::Tuple(row)) = ret.value().map(|node| node.classify())
                        && !row
                            .elts()
                            .iter()
                            .any(|e| matches!(e.classify(), ast::ExprKind::Starred(_)))
                    {
                        for (i, expr) in row.elts().iter().enumerate() {
                            if matches!(expr.classify(), ast::ExprKind::List(l) if l.elts().is_empty())
                            {
                                self.0.insert((row.range(), i));
                            }
                        }
                    }
                }
                _ => walk_stmt(self, stmt.classify()),
            }
        }
    }
    let mut fresh = Fresh::default();
    for stmt in function.body() {
        fresh.visit_stmt(stmt);
    }
    if fresh.0.is_empty() {
        return;
    }
    let mut rows: Vec<_> = returns
        .iter()
        .map(|&(ty, at)| (types.fields(ty).unwrap(), at))
        .collect();
    let width = rows[0].0.len();
    if rows.iter().any(|(row, _)| row.len() != width) {
        return;
    }
    for i in 0..width {
        let mut witnesses = rows
            .iter()
            .filter(|(_, at)| !fresh.0.contains(&(*at, i)))
            .map(|(row, _)| row[i]);
        if let Some(ty) = witnesses.next()
            && types.element(ty).is_some_and(|item| types.list(item) == ty)
            && witnesses.all(|other| other == ty)
        {
            for (row, at) in &mut rows {
                if fresh.0.contains(&(*at, i)) {
                    row[i] = ty;
                }
            }
        }
    }
    for ((ty, _), (row, _)) in returns.iter_mut().zip(rows) {
        *ty = types.tuple(row);
    }
}

/// An element inserted into a local container and its direct iteration source, when known.
struct Insertion<'a> {
    value: ast::Expr<'a>,
    index: Option<ast::Expr<'a>>,
    for_loop: Option<ast::StmtFor<'a>>,
    class: Option<usize>,
    erased: bool,
}

fn insertion_operand<'a>(
    stmt: ast::Stmt<'a>,
    name: &str,
    method: &str,
    indexed: bool,
) -> Option<(ast::Expr<'a>, Option<ast::Expr<'a>>)> {
    let call = stmt.as_expr_stmt()?.value().as_call_expr()?;
    let attr = call.func().as_attribute_expr()?;
    let [value] = call.arguments().args().as_array()?;
    let (owner, index) = if indexed {
        let sub = attr.value().as_subscript_expr()?;
        (&sub.value(), Some(sub.slice()))
    } else {
        (&attr.value(), None)
    };
    (attr.attr().as_str() == method
        && owner.as_name_expr()?.id() == name
        && call.arguments().keywords().is_empty())
    .then_some((value, index))
}

/// Two common forms of a first bucket insertion use setdefault directly
/// or bind its result for the very next append. Both need a layout for the
/// empty default before checking the call itself.
fn inserted_bucket<'a>(
    name: &str,
    stmt: ast::Stmt<'a>,
    next: Option<ast::Stmt<'a>>,
) -> Option<(ast::Expr<'a>, ast::Expr<'a>, ast::Expr<'a>)> {
    let (call, item) = match stmt.classify() {
        ast::StmtKind::Assign(a) => {
            let Some([ast::ExprKind::Name(alias)]) = a
                .targets()
                .as_array()
                .map(|nodes| nodes.map(|node| node.classify()))
            else {
                return None;
            };
            let call = a.value().as_call_expr()?;
            if alias.id() == name {
                return None;
            }
            let (item, _) = insertion_operand(next?, alias.id(), "append", false)?;
            (call, item)
        }
        ast::StmtKind::Expr(e) => {
            let append = e.value().as_call_expr()?;
            let attr = append.func().as_attribute_expr()?;
            let [item] = append.arguments().args().as_array()?;
            if attr.attr().as_str() != "append" || !append.arguments().keywords().is_empty() {
                return None;
            }
            (attr.value().as_call_expr()?, item)
        }
        _ => return None,
    };
    let method = call.func().as_attribute_expr()?;
    let [key, default] = call.arguments().args().as_array()?;
    (method.attr().as_str() == "setdefault"
        && method.value().as_name_expr()?.id() == name
        && call.arguments().keywords().is_empty()
        && matches!(default.classify(), ast::ExprKind::List(items) if items.elts().is_empty()))
    .then_some((key, default, item))
}

/// A fresh numeric comprehension can be returned before an indexed write
/// introduces another numeric kind. Use one object list from construction
/// so the early and late returns agree without converting any elements.
pub(super) fn returned_mixed_list(
    name: &str,
    display: ast::ExprListComp<'_>,
    later: ast::Suite<'_>,
) -> bool {
    fn floating(expression: ast::Expr<'_>) -> Option<bool> {
        match expression.classify() {
            ast::ExprKind::NumberLiteral(n) => match n.value() {
                ast::Number::Int(_) => Some(false),
                ast::Number::Float(_) => Some(true),
                _ => None,
            },
            ast::ExprKind::UnaryOp(op)
                if matches!(op.op(), ast::UnaryOp::USub | ast::UnaryOp::UAdd) =>
            {
                floating(op.operand())
            }
            _ => None,
        }
    }
    let Some(first) = floating(display.elt()) else {
        return false;
    };
    struct Stores<'a> {
        name: &'a str,
        first: bool,
        returned: bool,
        mixed: bool,
        rebound: bool,
    }
    impl<'a> Visitor<'a> for Stores<'_> {
        fn visit_stmt(&mut self, stmt: ast::Stmt<'a>) {
            if self.rebound || self.mixed {
                return;
            }
            let same = |e: ast::Expr<'_>| e.as_name_expr().is_some_and(|n| n.id() == self.name);
            match stmt.classify() {
                ast::StmtKind::FunctionDef(_) | ast::StmtKind::ClassDef(_) => {}
                ast::StmtKind::Return(ret) => self.returned |= ret.value().is_some_and(same),
                ast::StmtKind::Assign(a) => {
                    self.rebound = a.targets().iter().any(same);
                    if self.returned
                        && let Some([ast::ExprKind::Subscript(sub)]) = a
                            .targets()
                            .as_array()
                            .map(|nodes| nodes.map(|node| node.classify()))
                        && same(sub.value())
                        && !sub.slice().is_slice_expr()
                        && floating(a.value()) == Some(!self.first)
                    {
                        self.mixed = true;
                    }
                }
                ast::StmtKind::AnnAssign(a) => self.rebound = same(a.target()),
                ast::StmtKind::Delete(d) => self.rebound = d.targets().iter().any(same),
                _ => walk_stmt(self, stmt.classify()),
            }
        }
        fn visit_expr(&mut self, _: ast::Expr<'a>) {}
    }
    let mut uses = Stores {
        name,
        first,
        returned: false,
        mixed: false,
        rebound: false,
    };
    uses.visit_body(later);
    uses.mixed
}

/// Direct appends may share a declared class base or require erased
/// storage across ordinary if/for statements. Other statements and list
/// references end the search. Every actual store is still checked.
fn first_insertion<'ast>(
    checker: &Checker<'_>,
    name: &str,
    method: &str,
    indexed: bool,
    statements: ast::Suite<'ast>,
) -> Option<Insertion<'ast>> {
    struct Appends<'checker, 'graph, 'name, 'ast> {
        checker: &'checker Checker<'graph>,
        name: &'name str,
        method: &'name str,
        indexed: bool,
        insertion: Option<Insertion<'ast>>,
        original_class: Option<usize>,
        for_loop: Option<ast::StmtFor<'ast>>,
        widen: bool,
    }

    impl<'ast> Visitor<'ast> for Appends<'_, '_, '_, 'ast> {
        fn visit_stmt(&mut self, stmt: ast::Stmt<'ast>) {
            if self.insertion.is_some() && !self.widen {
                return;
            }
            if matches!(
                stmt.classify(),
                ast::StmtKind::FunctionDef(_) | ast::StmtKind::ClassDef(_)
            ) {
                self.widen = false;
                return;
            }
            if let ast::StmtKind::For(loop_) = stmt.classify() {
                self.widen &= !loop_.is_async();
                self.visit_expr(loop_.iter());
                self.visit_expr(loop_.target());
                let enclosing = self.for_loop.replace(loop_);
                self.visit_body(loop_.body());
                self.for_loop = enclosing;
                self.visit_body(loop_.orelse());
                return;
            }
            let heap_item = || {
                let call = stmt.as_expr_stmt()?.value().as_call_expr()?;
                let [heap, item] = call.arguments().args().as_array()?;
                (!self.indexed
                    && self.method == "append"
                    && heap.as_name_expr()?.id() == self.name
                    && matches!(
                        self.checker.resolve(call.func()),
                        Some(Binding::Intrinsic(Intrinsic::Heap(ir::Heap::Push, _)))
                    ))
                .then_some((item, None))
            };
            if let Some((value, index)) =
                insertion_operand(stmt, self.name, self.method, self.indexed).or_else(heap_item)
            {
                self.visit_expr(value);
                if self.insertion.is_some() && !self.widen {
                    return;
                }
                let class = value
                    .as_call_expr()
                    .and_then(|call| self.checker.class_reference(call.func()));
                if let Some(first) = &mut self.insertion {
                    if first.class.is_none() {
                        // A primitive first write cannot constrain a later
                        // object-valued local to its own layout. Retain each
                        // item's tag, even if a branch skips an earlier write.
                        // A semantic str narrowing can still leave an erased
                        // local after branch assignment or a str subclass test.
                        if self.checker.known_storage(value) == Some(Type::ObjectValue) {
                            first.erased = true;
                            self.widen = false;
                        }
                        return;
                    }
                    let declarations = self.checker.classes.declarations;
                    let common = first.class.zip(class).and_then(|(current, next)| {
                        std::iter::once(current)
                            .chain(declarations.definitions[current].bases.iter().copied())
                            .find(|&base| declarations.subclass(next, base))
                    });
                    first.class = common.or(self.original_class);
                    self.widen = common.is_some();
                } else {
                    self.original_class = class;
                    self.insertion = Some(Insertion {
                        value,
                        index,
                        for_loop: self.for_loop,
                        class,
                        erased: false,
                    });
                    self.widen = self.widen
                        && (class.is_some()
                            || self
                                .checker
                                .insertion_value_layout(value)
                                .is_some_and(|ty| self.checker.boxable_value(ty)));
                }
            } else {
                if !matches!(stmt.classify(), ast::StmtKind::If(_)) {
                    self.widen = false;
                }
                if self.insertion.is_none() || self.widen {
                    // With widening disabled, this is the old first-insertion scan.
                    walk_stmt(self, stmt.classify());
                }
            }
        }

        fn visit_expr(&mut self, expr: ast::Expr<'ast>) {
            if !self.widen {
                return;
            }
            if expr.as_name_expr().is_some_and(|n| n.id() == self.name) {
                self.widen = false;
            } else {
                walk_expr(self, expr.classify());
            }
        }
    }

    let mut appends = Appends {
        checker,
        name,
        method,
        indexed,
        insertion: None,
        original_class: None,
        for_loop: None,
        widen: !indexed && method == "append",
    };
    appends.visit_body(statements);
    appends.insertion
}

impl Checker<'_> {
    pub(super) fn empty_constructor(&self, value: ast::Expr<'_>, name: &str) -> bool {
        value.as_call_expr().is_some_and(|call| {
            call.arguments().is_empty() && self.unshadowed_builtin(call.func(), name)
        })
    }

    fn known_storage(&self, name: ast::Expr<'_>) -> Option<Type> {
        if let Some(&slot) = self.names.get(name.as_name_expr()?.id()) {
            return Some(self.locals[slot]);
        }
        let Binding::Value(definition) = self.resolve(name)? else {
            return None;
        };
        Some(
            self.globals
                .declared_type(self.globals.slot(definition, 0)?),
        )
    }

    fn iterated_layout(&self, ty: Type) -> Option<Type> {
        self.types
            .iteration_element(ty, false)
            .or_else(|| self.types.homogeneous_tuple_element(ty))
    }

    /// Use a later write as context for an empty display. For example, in
    /// `for row in rows(): out.extend(row)`, the element type comes from
    /// iterating the native result of rows() twice. Neither call nor store
    /// is lowered until its ordinary checked use.
    fn insertion_value_layout(&self, value: ast::Expr<'_>) -> Option<Type> {
        use crate::analysis::StoredValue;
        enum Projection<'a> {
            Item,
            Index(ast::Expr<'a>),
            FunctionList(&'a str),
            Call(&'a str, ast::ExprCall<'a>),
        }

        let session = &self.graph.session;
        let parsed = &self.graph.modules[self.module].parsed;
        // Constructor references are only hints for the native layout of a
        // display. The expression and arguments still run at the actual store.
        let item_type = |item: ast::Expr<'_>| {
            session.scalar_type(self.module, item).or_else(|| {
                let id = self.class_reference(item.as_call_expr()?.func())?;
                let ty = self.classes.declarations.instance(id);
                matches!(ty, Type::Class(_)).then_some(ty)
            })
        };
        let mut operand = value;
        let mut path = Vec::new();
        let source = loop {
            if let Some(ty) = session.insertion_scalar(self.module, operand) {
                break ty;
            }
            match operand.classify() {
                ast::ExprKind::Name(name) => {
                    // A loop header or a branch join can have several reaching
                    // definitions while the local already has one checked ABI.
                    // Use that layout for the empty container. Do not choose a
                    // defining expression, assume the slot is initialized, or
                    // forward a value. The ordinary read and all stores still
                    // run through the binder, including on exceptional edges.
                    let Some(stored) = session.stored_value(self.module, operand, parsed) else {
                        break self.locals[*self.names.get(name.id())?];
                    };
                    let rhs = match stored {
                        StoredValue::Parameter => {
                            let storage = self.known_storage(operand)?;
                            // A guard may already have eliminated the record
                            // alternative before this display. Use the active
                            // function projection only for a metadata layout
                            // hint. The later read and insert are still checked.
                            if matches!(path.last(), Some(Projection::FunctionList(_)))
                                && self.types.record_or_callback(storage)
                                && let Some(&slot) = self.names.get(operand.as_name_expr()?.id())
                                && let Some(&arm) = self.narrowed.get(&slot)
                                && matches!(arm, Type::FunctionValue | Type::Callable(_))
                            {
                                break arm;
                            }
                            break storage;
                        }
                        StoredValue::Expression(rhs) => rhs,
                        StoredValue::IterationItem(iter) => {
                            path.push(Projection::Item);
                            iter
                        }
                    };
                    // A back edge needs loop inference and could close a cycle.
                    if rhs.end() > operand.start() {
                        return None;
                    }
                    operand = rhs;
                }
                ast::ExprKind::Attribute(attr) => {
                    path.push(Projection::FunctionList(attr.attr().as_str()));
                    operand = attr.value();
                }
                ast::ExprKind::Call(call) => {
                    if let Some(Binding::Definition(id)) = self.resolve(call.func()) {
                        let signature = self.functions.get(&id)?;
                        break match self.inference {
                            Some(state) => state.pending.borrow()[signature.id].returns?,
                            None => signature.returns,
                        };
                    }
                    let method = call.func().as_attribute_expr()?;
                    path.push(Projection::Call(method.attr().as_str(), call));
                    operand = method.value();
                }
                ast::ExprKind::List(items) => {
                    let (first, rest) = items.elts().split_first()?;
                    let ty = item_type(first)?;
                    if rest.iter().any(|e| item_type(e) != Some(ty)) {
                        return None;
                    }
                    break self.types.list(ty);
                }
                ast::ExprKind::Tuple(fields) => {
                    let fields = fields.elts().iter().map(item_type).collect::<Option<_>>()?;
                    break self.types.tuple(fields);
                }
                ast::ExprKind::Subscript(sub) if !sub.slice().is_slice_expr() => {
                    path.push(Projection::Index(sub.slice()));
                    if let Some(ty) = self.known_storage(sub.value()) {
                        break ty;
                    }
                    operand = sub.value();
                }
                _ => return None,
            }
        };
        path.into_iter()
            .rev()
            .try_fold(source, |ty, projection| match projection {
                Projection::Item => self.iterated_layout(ty),
                Projection::FunctionList(name) => self.function_list(ty, name),
                Projection::Call(name, call) if ty == Type::Str => {
                    let (_, returns, _) = self.text_signature(name, call)?;
                    Some(returns)
                }
                Projection::Call(..) => None,
                Projection::Index(index) => {
                    if let Some((_, value)) = self.types.mapping(ty) {
                        return Some(value);
                    }
                    if let Some(fields) = self.types.fields(ty) {
                        let ast::Number::Int(i) = &index.as_number_literal_expr()?.value() else {
                            return None;
                        };
                        return fields.get(usize::try_from(i.as_i64()?).ok()?).copied();
                    }
                    self.types.indexed_element(ty)
                }
            })
            .filter(|&ty| ty != Type::Unrepresented)
    }

    /// Infer a weak get's optional payload from the next straight-line store.
    /// This is only a layout hint. Never execute the RHS early or fold a miss:
    /// a previous loop iteration or an alias may already have filled the map.
    pub(super) fn hint_weak_lookup(&self, rhs: ast::Expr<'_>, later: ast::Suite<'_>) {
        let Some(method) = rhs
            .as_call_expr()
            .and_then(|c| c.func().as_attribute_expr())
        else {
            return;
        };
        if method.attr().as_str() != "get" {
            return;
        }
        let Some(owner) = method.value().as_name_expr() else {
            return;
        };
        let Some(Type::WeakKeyDict(id)) = self.known_storage(method.value()) else {
            return;
        };
        if self.types.weak_value(id).is_some() {
            return;
        }
        for stmt in later {
            let assign = match stmt.classify() {
                ast::StmtKind::Expr(_) => continue,
                ast::StmtKind::Assign(a) => a,
                _ => return,
            };
            let Some([target]) = assign.targets().as_array() else {
                return;
            };
            if let Some(name) = target.as_name_expr() {
                if name.id() == owner.id() {
                    return;
                }
                continue;
            }
            let Some(index) = target.as_subscript_expr() else {
                return;
            };
            if !index
                .value()
                .as_name_expr()
                .is_some_and(|n| n.id() == owner.id())
            {
                return;
            }
            let mut value = assign.value();
            if let Some(crate::analysis::StoredValue::Expression(expr)) = self
                .graph
                .session
                .stored_value(self.module, value, &self.graph.modules[self.module].parsed)
                && expr.end() <= value.start()
            {
                value = expr;
            }
            let hint = self
                .known_storage(value)
                .or_else(|| {
                    self.class_reference(value.as_call_expr()?.func())
                        .map(Type::Class)
                })
                .or_else(|| self.insertion_value_layout(value));
            if let Some(ty @ (Type::Class(_) | Type::Int)) = hint
                && !self.types.is_value_struct(ty)
            {
                self.types.bind_weak_value(id, ty);
            }
            return;
        }
    }

    /// A literal string in a concatenation can suggest the layout of a
    /// later insertion before the enclosing loop has a local target. This
    /// never produces an operand. The normal checker must validate both
    /// sides of each operation and every write against the chosen layout.
    fn text_insertion_hint(&self, value: ast::Expr<'_>) -> bool {
        value.is_string_literal_expr()
            || self.known_storage(value) == Some(Type::Str)
            || matches!(value.classify(), ast::ExprKind::BinOp(op) if op.op() == ast::Operator::Add
                && (op.left().is_string_literal_expr() || op.right().is_string_literal_expr()))
    }

    pub(super) fn module_container_hint(
        &self,
        name: &str,
        value: ast::Expr<'_>,
        later: ast::Suite<'_>,
    ) -> Option<Type> {
        if matches!(value.classify(), ast::ExprKind::Dict(d) if d.items().is_empty())
            || self.empty_constructor(value, "dict")
        {
            return self.inserted_mapping(name, later);
        }
        if self.empty_constructor(value, "set") {
            let first = first_insertion(self, name, "add", false, later)?;
            let ty = self.insertion_value_layout(first.value).or_else(|| {
                if self.text_insertion_hint(first.value) {
                    return Some(Type::Str);
                }
                let source = first.for_loop?;
                let item = source.target().as_name_expr()?;
                if first.value.as_name_expr()?.id() != item.id()
                    || narrowing::assigned_names(source.body()).contains(item.id())
                {
                    return None;
                }
                let fields = source.iter().as_tuple_expr()?;
                (!fields.elts().is_empty()
                    && fields.elts().iter().all(|e| self.text_insertion_hint(e)))
                .then_some(Type::Str)
            })?;
            return self.types.table_key(ty).then(|| self.types.set(ty));
        }
        None
    }

    /// Use the first indexed store as context for an unannotated dictionary.
    /// Nested empty sets or lists also need an indexed insertion.
    /// These are layout hints only: every key, value and later write still
    /// passes through the normal checker before lowering.
    pub(super) fn inserted_mapping(&self, name: &str, later: ast::Suite<'_>) -> Option<Type> {
        struct Uses<'a, 'graph, 'ast> {
            checker: &'a Checker<'graph>,
            name: &'a str,
            store: Option<(ast::Expr<'ast>, ast::Expr<'ast>)>,
            added: Option<ast::Expr<'ast>>,
            done: bool,
        }
        impl<'ast> Visitor<'ast> for Uses<'_, '_, 'ast> {
            fn visit_body(&mut self, body: ast::Suite<'ast>) {
                for (i, stmt) in body.iter().enumerate() {
                    if self.done {
                        break;
                    }
                    if self.store.is_none()
                        && let Some((key, default, item)) =
                            inserted_bucket(self.name, stmt, body.get(i + 1))
                    {
                        self.store = Some((key, default));
                        self.added = Some(item);
                        self.done = true;
                        break;
                    }
                    self.visit_stmt(stmt);
                }
            }
            fn visit_stmt(&mut self, stmt: ast::Stmt<'ast>) {
                let indexed = |expr: ast::Expr<'ast>| {
                    expr.as_subscript_expr().filter(|sub| {
                        sub.value()
                            .as_name_expr()
                            .is_some_and(|n| n.id() == self.name)
                    })
                };
                match stmt.classify() {
                    ast::StmtKind::FunctionDef(_) | ast::StmtKind::ClassDef(_) => {}
                    ast::StmtKind::Assign(a) => {
                        if a.targets()
                            .iter()
                            .any(|t| t.as_name_expr().is_some_and(|n| n.id() == self.name))
                        {
                            self.done = true;
                        } else if self.store.is_none()
                            && let Some([target]) = a.targets().as_array()
                            && let Some(sub) = indexed(target)
                        {
                            self.store = Some((sub.slice(), a.value()));
                            self.done = !self.checker.empty_constructor(a.value(), "set")
                                && !matches!(a.value().classify(), ast::ExprKind::List(list) if list.elts().is_empty());
                        }
                    }
                    ast::StmtKind::Expr(_) => {
                        let Some((_, value)) = self.store else { return };
                        let method = if value.is_list_expr() {
                            "append"
                        } else {
                            "add"
                        };
                        if let Some((item, _)) = insertion_operand(stmt, self.name, method, true) {
                            self.added = Some(item);
                            self.done = true;
                        }
                    }
                    _ => walk_stmt(self, stmt.classify()),
                }
            }
            fn visit_expr(&mut self, _: ast::Expr<'ast>) {}
        }
        let mut uses = Uses {
            checker: self,
            name,
            store: None,
            added: None,
            done: false,
        };
        uses.visit_body(later);
        let (key, value) = uses.store?;
        let item = |expr: ast::Expr<'_>| {
            // A dynamic call or an unpacked loop variable may get its
            // scalar layout only after its actual operands are checked.
            if self.module_scope
                && let Some(ty) = self.types.mapping_operand(self.module, expr.range())
            {
                return Some(ty);
            }
            self.insertion_value_layout(expr).or_else(|| {
                (self.module_scope && self.text_insertion_hint(expr)).then_some(Type::Str)
            })
        };
        let hashable = |expr| item(expr).filter(|&ty| self.types.table_key(ty));
        let key = hashable(key)?;
        let value = if self.empty_constructor(value, "set") {
            self.types.set(hashable(uses.added?)?)
        } else if value.is_list_expr() {
            let element = match (uses.added?).classify() {
                ast::ExprKind::Tuple(row) => {
                    let fields = row.elts().iter().map(item).collect::<Option<Vec<_>>>()?;
                    self.types.tuple(fields)
                }
                value => item(value.view())?,
            };
            self.types.list(element)
        } else {
            // The first update can read the very dictionary whose value
            // type is still unknown. Infer the arithmetic layout from the
            // default and increment, then check the entire assignment.
            item(value).or_else(|| {
                let ast::ExprKind::BinOp(op) = value.classify() else {
                    return None;
                };
                if !matches!(op.op(), ast::Operator::Add | ast::Operator::Sub) {
                    return None;
                }
                let call = op.left().as_call_expr()?;
                let attr = call.func().as_attribute_expr()?;
                let [_, default] = call.arguments().args().as_array()?;
                (attr.attr().as_str() == "get"
                    && attr.value().as_name_expr()?.id() == name
                    && call.arguments().keywords().is_empty()
                    && item(default)? == Type::Int
                    && item(op.right())? == Type::Int)
                    .then_some(Type::Int)
            })?
        };
        Some(self.types.dict(key, value))
    }

    /// Supply context for a list defaultdict or comprehension of empty lists from an indexed
    /// append. Like other storage hints, the normal checker verifies all writes.
    pub(super) fn inserted_nested_list(
        &self,
        name: &str,
        default_list: bool,
        later: ast::Suite<'_>,
    ) -> Option<Type> {
        let insertion = first_insertion(self, name, "append", true, later)?;
        let scalar = |value: ast::Expr<'_>| {
            self.graph
                .session
                .scalar_type(self.module, value)
                .or_else(|| {
                    let item = value.as_name_expr()?;
                    if let Some(&slot) = self.names.get(item.id()) {
                        return Some(self.locals[slot]);
                    }
                    let loop_ = insertion.for_loop?;
                    let source = match loop_.target().classify() {
                        ast::ExprKind::Name(target) if target.id() == item.id() => loop_.iter(),
                        ast::ExprKind::Tuple(targets) => {
                            let zip = loop_.iter().as_call_expr()?;
                            if !self.unshadowed_builtin(zip.func(), "zip") {
                                return None;
                            }
                            let index = targets.elts().iter().position(|t| {
                                t.as_name_expr().is_some_and(|name| name.id() == item.id())
                            })?;
                            zip.arguments().args().get(index)?
                        }
                        _ => return None,
                    };
                    let &slot = self.names.get(source.as_name_expr()?.id())?;
                    self.types.element(self.locals[slot])
                })
        };
        let bucket = self.types.list(scalar(insertion.value)?);
        if default_list {
            let key = scalar(insertion.index?).filter(|&ty| self.types.table_key(ty))?;
            Some(self.types.default_sequence_dict(key, bucket))
        } else {
            Some(self.types.list(bucket))
        }
    }

    /// A concrete insertion can determine the layout of a fresh list or set. A set
    /// filled from an exact text iterator can also use its inferred element type.
    pub(super) fn inserted_element(
        &self,
        name: &str,
        set: bool,
        later: ast::Suite<'_>,
    ) -> Option<Type> {
        if let Some(ty) = self.single_insertion(name, set, later) {
            return Some(ty);
        }
        if set {
            return None;
        }
        let source = first_insertion(self, name, "extend", false, later)?.value;
        // Reversal preserves a sequence's item layout, not its container
        // identity. Use this fact only where extend consumes the iterator.
        if let ast::ExprKind::Call(call) = source.classify()
            && call.arguments().keywords().is_empty()
            && let Some([items]) = call.arguments().args().as_array()
            && !items.is_starred_expr()
            && self.unshadowed_builtin(call.func(), "reversed")
        {
            let ty = self.insertion_value_layout(items)?;
            return self
                .types
                .element(ty)
                .or_else(|| self.types.homogeneous_tuple_element(ty));
        }
        let ty = self.insertion_value_layout(source)?;
        self.iterated_layout(ty)
    }

    /// Recover scalar fields that the Python checker could not infer in an
    /// unannotated generator. Only a direct, unmodified range cursor supplies
    /// an int here. Reads and appends still go through normal checking.
    fn appended_tuple(&self, insertion: &Insertion<'_>) -> Option<Type> {
        let ast::ExprKind::Tuple(fields) = insertion.value.classify() else {
            return None;
        };
        let fields = fields
            .elts()
            .iter()
            .map(|e| {
                if let Some(ty) = self.graph.session.scalar_type(self.module, e) {
                    return Some(ty);
                }
                if let Some(loop_) = insertion.for_loop
                    && let Some(target) = loop_.target().as_name_expr()
                    && e.as_name_expr()
                        .is_some_and(|name| name.id() == target.id())
                    && !loop_.is_async()
                    && loop_
                        .iter()
                        .as_call_expr()
                        .is_some_and(|call| self.unshadowed_builtin(call.func(), "range"))
                    && !narrowing::assigned_names(loop_.body()).contains(target.id())
                {
                    return Some(Type::Int);
                }
                self.known_storage(e)
                    .filter(|ty| ty.builtin_scalar_name().is_some())
            })
            .collect::<Option<Vec<_>>>()?;
        Some(self.types.tuple(fields))
    }

    fn single_insertion(&self, name: &str, set: bool, later: ast::Suite<'_>) -> Option<Type> {
        // A fresh list replaced by the result of a text read has no append
        // sites. The subsequent checked assignment still validates the layout.
        if !set
            && let Some(ast::StmtKind::With(block)) = later.first().map(|node| node.classify())
            && let Some(ast::StmtKind::Assign(store)) =
                block.body().first().map(|node| node.classify())
            && matches!(&store.targets().slice(..).as_array().map(|nodes|nodes.map(|node|node.classify())), Some([ast::ExprKind::Name(n)]) if n.id() == name)
            && let Some(call) = store.value().as_call_expr()
            && let Some(attr) = call.func().as_attribute_expr()
            && attr.attr().as_str() == "readlines"
            && let Some(stream) = attr.value().as_name_expr()
            && block.items().iter().any(|item| {
                item.optional_vars()
                    .and_then(ast::Expr::as_name_expr)
                    .is_some_and(|v| v.id() == stream.id())
                    && item
                        .context_expr()
                        .as_call_expr()
                        .is_some_and(|ctor| self.unshadowed_builtin(ctor.func(), "open"))
            })
        {
            return Some(Type::Str);
        }
        let insertion =
            first_insertion(self, name, if set { "add" } else { "append" }, false, later)?;
        if let Some(class) = insertion.class {
            return Some(Type::Class(class));
        }
        if insertion.erased {
            return Some(Type::ObjectValue);
        }
        if !set {
            return self
                .insertion_value_layout(insertion.value)
                .or_else(|| self.appended_tuple(&insertion))
                .or_else(|| self.appended_groups(insertion.value, insertion.for_loop?));
        }
        if let Some(ty) = self.graph.session.scalar_type(self.module, insertion.value) {
            return Some(ty);
        }
        if let Some(element) = self.intersection_element(name, later) {
            return Some(element);
        }
        let for_loop = insertion.for_loop?;
        if self.returns == Type::Unrepresented {
            return None;
        }
        let item = for_loop.target().as_name_expr()?;
        let source = for_loop.iter().as_name_expr()?;
        let element = match self.locals[*self.names.get(source.id())?] {
            Type::Str => Type::Str,
            Type::Bytes | Type::ByteArray => Type::Int,
            _ => return None,
        };
        let assigned = narrowing::assigned_names(later);
        if for_loop.is_async()
            || insertion.value.as_name_expr()?.id() != item.id()
            || narrowing::assigned_names(for_loop.body()).contains(item.id())
            || assigned.contains(source.id())
        {
            return None;
        }
        (!assigned.contains(name)
            && !["len", "sorted", "list", "tuple"]
                .iter()
                .any(|builtin| assigned.contains(*builtin))
            && self.local_set_storage(name, element, for_loop, item.id(), later))
        .then_some(element)
    }

    /// Native set intersections require matching element layouts.
    fn intersection_element(&self, name: &str, later: ast::Suite<'_>) -> Option<Type> {
        let mut element = None;
        for stmt in later {
            let value = match stmt.classify() {
                ast::StmtKind::Assign(a) => a.value(),
                ast::StmtKind::Expr(e) => e.value(),
                ast::StmtKind::Return(r) => r.value()?,
                _ => continue,
            };
            if ast::helpers::any_over_expr(value, |expr| {
                let ast::ExprKind::BinOp(op) = expr.classify() else {
                    return false;
                };
                if op.op() != ast::Operator::BitAnd {
                    return false;
                }
                element = [(&op.left(), &op.right()), (&op.right(), &op.left())]
                    .into_iter()
                    .find_map(|(set, other)| {
                        if set.as_name_expr()?.id() != name {
                            return None;
                        }
                        self.types.set_element(self.known_storage(*other)?)
                    });
                element.is_some()
            }) {
                return element;
            }
        }
        None
    }

    /// Select iteration-derived native storage only when the fresh set cannot escape
    /// or receive an incompatible value. This runs before resolved IR exists, so it
    /// accepts only source operations whose exact receiver and operands prove that
    /// they cannot call Python code. Unknown operations require ordinary storage.
    ///
    /// ```python
    /// values = set()
    /// for char in text:
    ///     values.add(char)
    /// return sorted(values)
    /// ```
    fn local_set_storage(
        &self,
        name: &str,
        element: Type,
        insertion_loop: ast::StmtFor<'_>,
        item: &str,
        later: ast::Suite<'_>,
    ) -> bool {
        struct Uses<'checker, 'graph, 'ast> {
            checker: &'checker Checker<'graph>,
            name: &'checker str,
            element: Type,
            insertion_loop: ast::StmtFor<'ast>,
            item: &'checker str,
            in_insertion_loop: bool,
            safe: bool,
        }

        impl Uses<'_, '_, '_> {
            fn owner(&self, value: ast::Expr<'_>) -> bool {
                value
                    .as_name_expr()
                    .is_some_and(|name| name.id() == self.name)
            }

            fn fits(&self, value: ast::Expr<'_>) -> bool {
                self.exact_scalar(value) == Some(self.element)
            }

            /// A native scalar or intrinsic result cannot dispatch an overloaded
            /// Python operator. ty assignability alone does not establish that fact.
            fn exact_scalar(&self, value: ast::Expr<'_>) -> Option<Type> {
                let scalar = |ty| {
                    matches!(
                        ty,
                        Type::Bool | Type::Int | Type::Float | Type::Str | Type::Bytes
                    )
                    .then_some(ty)
                };
                match value.classify() {
                    ast::ExprKind::Name(name)
                        if self.in_insertion_loop && name.id() == self.item =>
                    {
                        scalar(self.element)
                    }
                    ast::ExprKind::Name(name) => self
                        .checker
                        .names
                        .get(name.id())
                        .and_then(|&slot| scalar(self.checker.locals[slot])),
                    ast::ExprKind::NumberLiteral(_)
                    | ast::ExprKind::BooleanLiteral(_)
                    | ast::ExprKind::StringLiteral(_)
                    | ast::ExprKind::BytesLiteral(_) => self
                        .checker
                        .graph
                        .session
                        .scalar_type(self.checker.module, value)
                        .and_then(scalar),
                    ast::ExprKind::Call(call)
                        if self.checker.unshadowed_builtin(call.func(), "len")
                            && matches!(call.arguments().args().as_array(), Some([arg]) if self.owner(arg))
                            && call.arguments().keywords().is_empty() =>
                    {
                        Some(Type::Int)
                    }
                    ast::ExprKind::BinOp(binary)
                        if self.exact_scalar(binary.left()).is_some()
                            && self.exact_scalar(binary.right()).is_some() =>
                    {
                        self.checker
                            .graph
                            .session
                            .scalar_type(self.checker.module, value)
                            .and_then(scalar)
                    }
                    ast::ExprKind::UnaryOp(unary)
                        if self.exact_scalar(unary.operand()).is_some() =>
                    {
                        self.checker
                            .graph
                            .session
                            .scalar_type(self.checker.module, value)
                            .and_then(scalar)
                    }
                    ast::ExprKind::Compare(compare)
                        if compare.ops().len() == 1
                            && matches!(
                                compare.ops().at(0),
                                ast::CmpOp::In | ast::CmpOp::NotIn
                            )
                            && self.owner(compare.operands().at(1))
                            && self.fits(compare.operands().at(0)) =>
                    {
                        Some(Type::Bool)
                    }
                    ast::ExprKind::Compare(compare)
                        if compare
                            .operands()
                            .iter()
                            .all(|operand| self.exact_scalar(operand).is_some()) =>
                    {
                        Some(Type::Bool)
                    }
                    ast::ExprKind::BoolOp(boolean)
                        if boolean
                            .values()
                            .iter()
                            .all(|operand| self.exact_scalar(operand).is_some()) =>
                    {
                        self.checker
                            .graph
                            .session
                            .scalar_type(self.checker.module, value)
                            .and_then(scalar)
                    }
                    _ => None,
                }
            }
        }

        impl<'ast> Visitor<'ast> for Uses<'_, '_, 'ast> {
            fn visit_stmt(&mut self, stmt: ast::Stmt<'ast>) {
                if !self.safe {
                    return;
                }
                match stmt.classify() {
                    ast::StmtKind::For(loop_) if loop_.is_same_node(self.insertion_loop) => {
                        self.visit_expr(loop_.iter());
                        self.in_insertion_loop = true;
                        self.visit_body(loop_.body());
                        self.in_insertion_loop = false;
                        self.visit_body(loop_.orelse());
                    }
                    ast::StmtKind::Expr(stmt) => self.visit_expr(stmt.value()),
                    ast::StmtKind::Return(stmt) => {
                        if let Some(value) = &stmt.value() {
                            self.visit_expr(*value);
                        }
                    }
                    ast::StmtKind::Assign(stmt)
                        if stmt.targets().iter().all(ast::Expr::is_name_expr) =>
                    {
                        for target in stmt.targets() {
                            self.visit_expr(target);
                        }
                        self.visit_expr(stmt.value());
                    }
                    ast::StmtKind::If(branch) => {
                        for test in std::iter::once(branch.test()).chain(
                            branch
                                .elif_else_clauses()
                                .iter()
                                .filter_map(|clause| clause.test()),
                        ) {
                            if self.exact_scalar(test).is_none() {
                                self.safe = false;
                                return;
                            }
                            self.visit_expr(test);
                        }
                        self.visit_body(branch.body());
                        for clause in branch.elif_else_clauses() {
                            self.visit_body(clause.body());
                        }
                    }
                    ast::StmtKind::Pass(_)
                    | ast::StmtKind::Break(_)
                    | ast::StmtKind::Continue(_) => {}
                    _ => self.safe = false,
                }
            }

            fn visit_expr(&mut self, expr: ast::Expr<'ast>) {
                if !self.safe {
                    return;
                }
                match expr.classify() {
                    ast::ExprKind::Call(call) => {
                        if let ast::ExprKind::Attribute(attr) = call.func().classify()
                            && self.owner(attr.value())
                            && matches!(attr.attr().as_str(), "add" | "discard")
                            && let Some([value]) = call.arguments().args().as_array()
                            && call.arguments().keywords().is_empty()
                            && self.fits(value)
                        {
                            self.visit_expr(value);
                        } else if let Some([value]) = call.arguments().args().as_array()
                            && self.owner(value)
                            && call.arguments().keywords().is_empty()
                            && ["len", "sorted", "list", "tuple"].iter().any(|builtin| {
                                self.checker.unshadowed_builtin(call.func(), builtin)
                            })
                        {
                            // These builtins read the set without exposing it to Python code.
                        } else {
                            self.safe = false;
                        }
                    }
                    ast::ExprKind::Compare(compare)
                        if compare.ops().len() == 1
                            && matches!(
                                compare.ops().at(0),
                                ast::CmpOp::In | ast::CmpOp::NotIn
                            )
                            && self.owner(compare.operands().at(1))
                            && self.fits(compare.operands().at(0)) =>
                    {
                        self.visit_expr(compare.operands().at(0));
                    }
                    ast::ExprKind::BinOp(binary) if self.exact_scalar(expr).is_some() => {
                        self.visit_expr(binary.left());
                        self.visit_expr(binary.right());
                    }
                    ast::ExprKind::Compare(compare) if self.exact_scalar(expr).is_some() => {
                        for operand in compare.operands() {
                            self.visit_expr(operand);
                        }
                    }
                    ast::ExprKind::UnaryOp(unary) if self.exact_scalar(expr).is_some() => {
                        self.visit_expr(unary.operand());
                    }
                    ast::ExprKind::BoolOp(boolean) if self.exact_scalar(expr).is_some() => {
                        for operand in boolean.values() {
                            self.visit_expr(operand);
                        }
                    }
                    ast::ExprKind::Name(name) => self.safe &= name.id() != self.name,
                    ast::ExprKind::NumberLiteral(_)
                    | ast::ExprKind::BooleanLiteral(_)
                    | ast::ExprKind::StringLiteral(_)
                    | ast::ExprKind::BytesLiteral(_)
                    | ast::ExprKind::NoneLiteral(_) => {}
                    ast::ExprKind::List(_) | ast::ExprKind::Tuple(_) => {
                        ruff_python_ast::visitor::walk_expr(self, expr.classify());
                    }
                    _ => self.safe = false,
                }
            }
        }

        let mut uses = Uses {
            checker: self,
            name,
            element,
            insertion_loop,
            item,
            in_insertion_loop: false,
            safe: true,
        };
        uses.visit_body(later);
        uses.safe
    }

    /// A later direct call can supply the same Callable context as an inline lambda.
    /// Its body and every use of the resulting local are still checked normally.
    pub(super) fn local_lambda_context(&self, local: &str, later: ast::Suite<'_>) -> Option<Type> {
        struct Calls<'a, F> {
            hint: Option<Type>,
            context: &'a F,
        }
        impl<'ast, F: Fn(ast::ExprCall<'_>) -> Option<Type>> Visitor<'ast> for Calls<'_, F> {
            fn visit_stmt(&mut self, stmt: ast::Stmt<'ast>) {
                if self.hint.is_none()
                    && !matches!(
                        stmt.classify(),
                        ast::StmtKind::FunctionDef(_) | ast::StmtKind::ClassDef(_)
                    )
                {
                    walk_stmt(self, stmt.classify());
                }
            }

            fn visit_expr(&mut self, expr: ast::Expr<'ast>) {
                match expr.classify() {
                    ast::ExprKind::Call(call) if self.hint.is_none() => {
                        self.hint = (self.context)(call)
                    }
                    ast::ExprKind::Lambda(_)
                    | ast::ExprKind::Generator(_)
                    | ast::ExprKind::ListComp(_)
                    | ast::ExprKind::SetComp(_)
                    | ast::ExprKind::DictComp(_) => return,
                    _ => {}
                }
                if self.hint.is_none() {
                    ruff_python_ast::visitor::walk_expr(self, expr.classify());
                }
            }
        }

        let assigned = narrowing::assigned_names(later);
        if assigned.contains(local) {
            return None;
        }
        let context = |call: ast::ExprCall<'_>| {
            let mut root = call.func();
            while let ast::ExprKind::Attribute(attr) = root.classify() {
                root = attr.value();
            }
            let name = root.as_name_expr()?.id();
            if assigned.contains(name)
                || self.names.contains_key(name)
                || self.local_functions.contains_key(name)
            {
                return None;
            }
            let Binding::Definition(definition) = self.resolve(call.func())? else {
                return None;
            };
            let params = &self.functions.get(&definition)?.params;
            params.iter().enumerate().find_map(|(index, param)| {
                let arg = param
                    .kind
                    .known_argument(call.arguments(), index, &param.name)?;
                let ty = self.types.payload(param.ty).unwrap_or(param.ty);
                (arg.as_name_expr()?.id() == local && self.types.signature(ty).is_some())
                    .then_some(ty)
            })
        };
        let mut calls = Calls {
            hint: None,
            context: &context,
        };
        calls.visit_body(later);
        calls.hint
    }

    /// In a truthy branch, an immediately repeated native dict lookup is present
    /// until the first possible effect. An exact local list/set receiver and
    /// a literal string key cannot execute Python code before reading the argument.
    pub(super) fn immediate_present_subscript(
        &self,
        test: ast::Expr<'_>,
        body: ast::Suite<'_>,
    ) -> Option<ruff_text_size::TextRange> {
        fn literal_lookup(expression: ast::Expr<'_>) -> Option<(&str, &str)> {
            let ast::ExprKind::Subscript(sub) = expression.classify() else {
                return None;
            };
            let ast::ExprKind::Name(name) = sub.value().classify() else {
                return None;
            };
            let ast::ExprKind::StringLiteral(key) = sub.slice().classify() else {
                return None;
            };
            Some((name.id(), key.value().to_str()))
        }
        let (name, key) = literal_lookup(test)?;
        let &dict = self.names.get(name)?;
        let (key_type, value_type) = self.types.mapping(self.locals[dict])?;
        if key_type != Type::Str || self.types.payload(value_type).is_none() {
            return None;
        }
        let ast::StmtKind::Expr(stmt) = (body.first()?).classify() else {
            return None;
        };
        let ast::ExprKind::Call(call) = stmt.value().classify() else {
            return None;
        };
        let ast::ExprKind::Attribute(method) = call.func().classify() else {
            return None;
        };
        let ast::ExprKind::Name(receiver) = method.value().classify() else {
            return None;
        };
        let &owner = self.names.get(receiver.id())?;
        let ty = self.locals[owner];
        let intrinsic = (method.attr().as_str() == "add" && self.types.set_element(ty).is_some())
            || (method.attr().as_str() == "append" && self.types.element(ty).is_some());
        let [argument] = call.arguments().args().as_array()?;
        (intrinsic
            && call.arguments().keywords().is_empty()
            && literal_lookup(argument) == Some((name, key)))
        .then(|| argument.range())
    }

    /// Choose a layout without evaluating the RHS or assuming it will run.
    /// The ordinary assignment checker still verifies the actual payload in
    /// each arm, including the producer, element type and local binding.
    fn branch_payload(&self, rhs: ast::Expr<'_>) -> Option<Type> {
        let session = &self.graph.session;
        if let ast::ExprKind::List(list) = rhs.classify() {
            let mut elements = list
                .elts()
                .iter()
                .map(|e| session.scalar_type(self.module, e));
            let first = elements.next()??;
            return elements
                .all(|ty| ty == Some(first))
                .then(|| self.types.list(first));
        }
        let known = match rhs.classify() {
            ast::ExprKind::Call(call) => match self.resolve(call.func()) {
                Some(Binding::Definition(id)) => self.functions.get(&id).map(|sig| sig.returns),
                _ => None,
            },
            ast::ExprKind::Name(n) => self
                .stored_name(n.id())
                .filter(|id| self.assigned.contains(id))
                .map(|id| self.locals[id]),
            _ => None,
        };
        if let Some(list) = known.filter(|&ty| self.types.element(ty).is_some()) {
            return Some(list);
        }
        if rhs.is_call_expr() && session.is_string_list(self.module, rhs) {
            return Some(self.types.list(Type::Str));
        }
        session.scalar_type(self.module, rhs)
    }

    // An exhaustive numeric branch may require both integer and float
    // storage. These are layout hints only. Never speculatively lower a
    // call, run a descriptor, or assume that a checked field is present.
    fn branch_number(&self, value: ast::Expr<'_>) -> Option<Type> {
        let ty = if let Some(field) = value.as_attribute_expr() {
            let receiver = self.known_storage(field.value())?;
            let Type::Class(class) = receiver else {
                return None;
            };
            let name = field.attr().as_str();
            self.declared_field(class, name)
                .map(|(_, ty)| ty)
                .or_else(|| self.setup_field(receiver, name).map(|field| field.ty))?
        } else if let ast::ExprKind::BinOp(op) = value.classify()
            && matches!(
                op.op(),
                ast::Operator::Add | ast::Operator::Sub | ast::Operator::Mult
            )
        {
            let left = self.branch_number(op.left())?;
            let right = self.branch_number(op.right())?;
            if left == Type::Float || right == Type::Float {
                Type::Float
            } else {
                Type::Int
            }
        } else {
            self.known_storage(value)
                .or_else(|| literals::scalar_hint(self.graph, self.module, value))?
        };
        matches!(ty, Type::Int | Type::Float).then_some(ty)
    }

    /// Join direct assignments across an exhaustive conditional before its first
    /// suite fixes a local's storage. This supplies a layout for empty-list arms
    /// and nullable scalar or list arms while retaining normal definite-assignment checks.
    pub(super) fn branch_layouts(
        &mut self,
        body: ast::Suite<'_>,
        clauses: ast::NodeList<'_, ast::kind::ElifElseClause>,
    ) -> Result<(), String> {
        if !clauses.last().is_some_and(|c| c.test().is_none())
            || !body.iter().any(|stmt| matches!(stmt.classify(), ast::StmtKind::Assign(assign)
                if matches!(assign.targets().as_array().map(|nodes|nodes.map(|node|node.classify())), Some([ast::ExprKind::Name(name)]) if !self.names.contains_key(name.id()))))
        {
            return Ok(());
        }
        let mut arms = HashMap::new();
        for (arm, suite) in std::iter::once(body)
            .chain(clauses.iter().map(|c| c.body()))
            .enumerate()
        {
            for stmt in suite {
                if let ast::StmtKind::Assign(a) = stmt.classify()
                    && let Some([ast::ExprKind::Name(n)]) = a
                        .targets()
                        .as_array()
                        .map(|nodes| nodes.map(|node| node.classify()))
                    && !self.names.contains_key(n.id())
                    && self.global_assignment(stmt).is_none()
                {
                    let (_, values, unique) = arms.entry(n.id()).or_insert((n, Vec::new(), true));
                    // Total store count alone cannot distinguish two
                    // writes on a single path and no write on a sibling.
                    *unique &= values.len() == arm;
                    values.push(a.value());
                }
            }
        }
        for (name, (site, values, unique)) in arms {
            if !unique || values.len() != clauses.len() + 1 {
                continue;
            }
            if let Some(first) = self.branch_number(values[0]) {
                let mut mixed = false;
                if values[1..].iter().all(|e| {
                    let Some(ty) = self.branch_number(*e) else {
                        return false;
                    };
                    mixed |= ty != first;
                    true
                }) && mixed
                {
                    self.declare(name, self.types.int_or_float(), &site)?;
                    continue;
                }
            }
            if values
                .iter()
                .all(|e| matches!(e.classify(), ast::ExprKind::List(_)))
                && values
                    .iter()
                    .any(|e| matches!(e.classify(), ast::ExprKind::List(l) if l.elts().is_empty()))
            {
                let mut elements = values.iter().flat_map(|e| {
                    let ast::ExprKind::List(list) = e.classify() else {
                        unreachable!()
                    };
                    list.elts()
                        .iter()
                        .map(|element| self.graph.session.scalar_type(self.module, element))
                });
                if let Some(Some(first)) = elements.next()
                    && elements.all(|ty| ty == Some(first))
                {
                    self.declare(name, self.types.list(first), &site)?;
                }
            } else if values
                .iter()
                .any(|e| matches!(e.classify(), ast::ExprKind::NoneLiteral(_)))
            {
                let mut concrete = values
                    .iter()
                    .filter(|e| !matches!(e.classify(), ast::ExprKind::NoneLiteral(_)))
                    .map(|e| self.branch_payload(*e));
                if let Some(Some(first)) = concrete.next()
                    && concrete.all(|ty| ty == Some(first))
                {
                    self.declare(name, self.types.optional(first), &site)?;
                }
            }
        }
        Ok(())
    }
}

enum SignatureUse {
    Return,
    Callable {
        skip: usize,
        expected: Option<(Vec<Type>, Type)>,
    },
}

/// Return information required the next time discovery visits this signature.
#[derive(Clone, Copy)]
enum ReturnDiscovery {
    Declared,
    /// The checked body has no arguments, source callees or mutable layout inputs.
    Independent,
    Body,
    Waiting(u32),
    Checked,
}

struct Pending {
    used_as_value: bool,
    inferred_params: Vec<bool>,
    params: Vec<Option<Type>>,
    none_defaults: Vec<usize>,
    document_parameters: Vec<usize>,
    document_return: Option<Type>,
    returns: Option<Type>,
    /// Storage requested by a checked consumer of this unannotated return.
    return_context: Option<Type>,
    return_context_consumers: Vec<(usize, usize)>,
    return_context_refused: bool,
    discovery: ReturnDiscovery,
}

impl Pending {
    fn is_resolved(&self) -> bool {
        self.returns.is_some() && self.params.iter().all(Option::is_some)
    }

    fn unresolved(
        &self,
        graph: &SourceGraph,
        module: ModuleId,
        function: ast::StmtFunctionDef<'_>,
        signature: &Signature,
    ) -> Option<Report> {
        let parameter = self.params.iter().position(Option::is_none);
        if parameter.is_none() && self.returns.is_some() {
            return None;
        }
        let source = &graph.modules[module].source;
        let report = if self.used_as_value {
            Report::at(
                source,
                &function,
                "this callable needs a fixed signature. Annotate its parameters and return type or call it directly",
            )
            .classified(Kind::UnsupportedRepresentation)
        } else if let Some(index) = parameter {
            let name = &signature.params[index].name;
            Report::at(
                source,
                &function,
                format!(
                    "cannot infer parameter {name:?}. Add an annotation or a concrete direct call"
                ),
            )
            .classified(
                if signature.inferred_formal(index) && graph.modules[module].is_program_source() {
                    Kind::UnsupportedRepresentation
                } else {
                    Kind::Ordinary
                },
            )
        } else {
            Report::at(
                source,
                &function,
                "cannot infer function return type. Add a return annotation",
            )
        };
        Some(report.in_module(graph, module))
    }
}

/// An annotated sequence keeps its declared list layout and the layout observed at calls.
struct SequenceParameter {
    declared_list: Type,
    observed: Option<Type>,
}

impl SequenceParameter {
    /// Containers may join without losing the actual record element type.
    /// A cast changes neither owner nor element representation.
    fn element(types: &Types, layout: Type) -> Option<Type> {
        types
            .element(layout)
            .or_else(|| types.var_tuple_element(layout))
            .or_else(|| types.sequence_union_element(layout))
    }
}

enum MissingInput {
    Uncalled,
    NoneDefault,
}

/// Checked calls and function bodies supply missing parameter and return types.
/// Once signatures settle, the final body check produces the operations for local callbacks.
#[derive(Default)]
pub(super) struct Inference {
    pending: RefCell<Vec<Pending>>,
    pub(super) generics: RefCell<HashMap<usize, function_generics::Contract>>,
    /// A fully bound initializer call supplied this fixed callback to the physical formal.
    callback_arguments: RefCell<HashMap<(ModuleId, TextRange), Option<usize>>>,
    /// An empty argument provides a container but no element evidence.
    empty_list_arguments: RefCell<HashSet<(usize, usize)>>,
    /// An observed append that required wider storage for an incoming list.
    list_writes: RefCell<HashMap<(usize, usize), (Type, Type)>>,
    sequence_parameters: RefCell<HashMap<(usize, usize), SequenceParameter>>,
    argument_conflicts: RefCell<HashMap<(usize, usize), (ModuleId, Failure)>>,
    field_updates: RefCell<HashMap<(usize, usize), Type>>,
    late_slots: RefCell<std::collections::BTreeMap<(usize, String), Type>>,
    revision: Cell<usize>,
    widened: Cell<bool>,
    mapping_displays: Cell<bool>,
    pub(super) map_returns: HashMap<usize, TypeDeclaration>,
}

impl Inference {
    /// Use the binder's formal order, before waiting for a return layout. A saved
    /// slot is reliable here only if no later operand could have overwritten it.
    fn observe_callbacks(
        &self,
        checker: &Checker<'_>,
        call: ast::ExprCall<'_>,
        signature: &Signature,
        args: &ir::CallArgs,
    ) {
        let callback = |index: usize| {
            let value = &args.values[index];
            match value.kind {
                ExprKind::Local(slot) if index + 1 == args.values.len() => {
                    checker.saved_call_target(slot)
                }
                _ => value.unbound_function(),
            }
        };
        if signature.asynchronous || !args.order.iter().any(|&i| callback(i).is_some()) {
            return;
        }
        if let Some(Binding::Definition(owner)) = checker.resolve(call.func())
            && checker
                .functions
                .get(&owner)
                .is_some_and(|f| f.id == signature.id)
            && let Some(function) = checker.graph.modules[owner.module]
                .parsed
                .suite()
                .at(owner.statement)
                .as_function_def_stmt()
            && checker.fixed_callback_call(call)
        {
            let mut callbacks = self.callback_arguments.borrow_mut();
            for (parameter, &index) in
                closed_calls::parameters(function.parameters()).zip(&args.order)
            {
                if parameter.annotation().is_none()
                    && let Some(id) = callback(index)
                {
                    let target = callbacks
                        .entry((owner.module, parameter.name().range()))
                        .or_insert(Some(id));
                    if *target != Some(id) {
                        *target = None;
                    }
                }
            }
        }
    }

    pub fn register(
        &self,
        params: Vec<Option<Type>>,
        returns: Option<Type>,
        none_defaults: Vec<usize>,
    ) -> usize {
        // Even a fully annotated return can have an unannotated default that a
        // supplied argument must widen from None to its nullable scalar layout.
        if !none_defaults.is_empty() {
            self.widened.set(true);
        }
        let mut pending = self.pending.borrow_mut();
        let id = pending.len();
        pending.push(Pending {
            used_as_value: false,
            inferred_params: params.iter().map(Option::is_none).collect(),
            params,
            none_defaults,
            document_parameters: Vec::new(),
            document_return: None,
            returns,
            return_context: None,
            return_context_consumers: Vec::new(),
            return_context_refused: false,
            discovery: if returns.is_some() {
                ReturnDiscovery::Declared
            } else {
                ReturnDiscovery::Body
            },
        });
        id
    }

    /// Register a fixed keyword before the two variadic packs. This happens
    /// during declaration collection, before argument discovery. Only
    /// fixed source parameters have default, document or sequence indices.
    pub(super) fn insert_fixed_keyword(&self, id: usize, index: usize, ty: Type) -> bool {
        if self.generics.borrow().contains_key(&id)
            || self
                .sequence_parameters
                .borrow()
                .keys()
                .any(|&(owner, slot)| owner == id && slot >= index)
        {
            return false;
        }
        let mut pending = self.pending.borrow_mut();
        let inputs = &mut pending[id];
        if index >= inputs.params.len()
            || inputs
                .none_defaults
                .iter()
                .chain(&inputs.document_parameters)
                .any(|&slot| slot >= index)
        {
            return false;
        }
        inputs.params.insert(index, Some(ty));
        inputs.inferred_params.insert(index, false);
        true
    }

    /// Start a second inference at the same declaration, before any calls
    /// have supplied their argument layouts. Never inherit observations.
    pub(super) fn duplicate_producer(&self, id: usize) -> usize {
        let (params, returns, none) = {
            let pending = self.pending.borrow();
            let original = &pending[id];
            (
                original.params.clone(),
                original.returns,
                original.none_defaults.clone(),
            )
        };
        let copy = self.register(params, returns, none);
        let mut generics = self.generics.borrow_mut();
        if let Some(contract) = generics.get(&id).cloned() {
            generics.insert(copy, contract);
        }
        copy
    }

    pub(super) fn sequence_parameters(&self, id: usize, parameters: Vec<(usize, Type)>) {
        if !parameters.is_empty() {
            self.sequence_parameters
                .borrow_mut()
                .extend(parameters.into_iter().map(|(index, declared_list)| {
                    (
                        (id, index),
                        SequenceParameter {
                            declared_list,
                            observed: None,
                        },
                    )
                }));
            self.widened.set(true);
        }
    }

    /// An empty list display still needs the declaration's item type after an earlier tuple.
    pub(super) fn sequence_context(
        &self,
        id: usize,
        index: usize,
        expected: Type,
        site: ast::Expr<'_>,
    ) -> Type {
        if site.is_list_expr()
            && let Some(parameter) = self.sequence_parameters.borrow().get(&(id, index))
        {
            parameter.declared_list
        } else {
            expected
        }
    }

    pub(super) fn sequence_member(
        &self,
        id: usize,
        index: usize,
        actual: Type,
        checker: &Checker<'_>,
    ) -> Option<Type> {
        let types = checker.types;
        let parameters = self.sequence_parameters.borrow();
        let parameter = parameters.get(&(id, index))?;
        let list = parameter.declared_list;
        let item = types.element(list)?;
        // A read-only interface can observe a more specific backing list.
        // A cast can also assert a subclass that is absent at runtime. Keep
        // the actual storage and check the body against its actual element.
        // Never reinterpret a writable list or combine unrelated layouts.
        if let Type::Class(declared) = item
            && let Some(Type::Class(element)) = SequenceParameter::element(types, actual)
            && element != declared
            && !types.is_value_struct(item)
            && !types.is_value_struct(Type::Class(element))
            && (checker.classes.declarations.subclass(element, declared)
                || checker.classes.declarations.subclass(declared, element))
            && parameter.observed.is_none_or(|seen| {
                SequenceParameter::element(types, seen) == Some(Type::Class(element))
            })
        {
            return Some(actual);
        }
        if actual == list || types.sequence_union_element(actual) == Some(item) {
            Some(actual)
        } else if types.is_plain_tuple(actual) || types.var_tuple_element(actual).is_some() {
            Some(types.var_tuple(item))
        } else {
            None
        }
    }

    /// Bind the concrete container after its element layout has been checked. A second
    /// different container widens the slot once, without changing either caller's storage.
    pub(super) fn bind_sequence(
        &self,
        id: usize,
        index: usize,
        member: Type,
        checker: &Checker<'_>,
        value: Expr,
        site: ast::Expr<'_>,
    ) -> Result<Expr, String> {
        let value = checker.coerce(value, member, &site)?;
        let mut sequences = self.sequence_parameters.borrow_mut();
        let parameter = sequences.get_mut(&(id, index)).unwrap();
        let layout = if let Some(seen) = parameter.observed
            && seen != member
        {
            let types = checker.types;
            let element = SequenceParameter::element(types, member);
            let list = if element == SequenceParameter::element(types, seen)
                && let Some(element @ Type::Class(_)) = element
            {
                // Keep the proven common element when a later caller or
                // inference pass widens the set of physical owners.
                types.list(element)
            } else {
                parameter.declared_list
            };
            types.sequence_union(list)
        } else {
            member
        };
        parameter.observed = Some(layout);
        if self.parameter(id, index) != Some(layout) {
            self.widen_parameter(id, index, layout);
        }
        checker.coerce(value, layout, &site)
    }

    /// Passing a function as a value is itself an observation of each
    /// accepted layout. A list callback uses the list pointer ABI, while
    /// a Sequence callback must accept both lists and tuples even when
    /// every direct call in the program only passes a list.
    fn expose_sequence(&self, id: usize, index: usize, actual: Type, types: &Types) {
        let slot = (id, index);
        let mut sequences = self.sequence_parameters.borrow_mut();
        let Some(parameter) = sequences.get_mut(&slot) else {
            return;
        };
        if parameter.declared_list == actual {
            sequences.remove(&slot);
        } else if types.sequence_union_element(actual).is_some()
            && types.element(parameter.declared_list) == types.sequence_union_element(actual)
        {
            parameter.observed = Some(actual);
        } else {
            return;
        }
        if self.parameter(id, index) != Some(actual) {
            self.widen_parameter(id, index, actual);
        }
    }

    pub(super) fn document_annotations(
        &self,
        id: usize,
        parameters: Vec<usize>,
        returns: Option<Type>,
    ) {
        if !parameters.is_empty() || returns.is_some() {
            self.widened.set(true);
            let pending = &mut self.pending.borrow_mut()[id];
            pending.document_parameters = parameters;
            pending.document_return = returns;
        }
    }

    pub(super) fn discover_mapping_stores(&self) {
        self.widened.set(true);
    }

    pub(super) fn discover_module_list(&self, types: &Types, owner: DefinitionId) {
        types.infer_module_list(owner);
        self.widened.set(true);
    }

    /// A later use may constrain the storage of a fresh display.
    pub(super) fn discover_displays(
        &self,
        graph: &SourceGraph,
        module: ModuleId,
        function: Option<ast::StmtFunctionDef<'_>>,
    ) {
        if self.mapping_displays.get() {
            return;
        }
        let table = graph
            .session
            .has_annotated_display(module, function, |annotation, value| {
                if matches!(value.classify(), ast::ExprKind::List(l) if l.elts().is_empty())
                    && documents::collects_lists(graph, module, annotation)
                {
                    self.widened.set(true);
                }
                matches!(value.classify(), ast::ExprKind::Dict(d) if !d.items().is_empty())
                    && documents::constant(value)
            });
        if table {
            self.mapping_displays.set(true);
            self.widened.set(true);
        }
    }

    // Use the bound argument's storage before coercion. A map child still needs
    // its ordinary shape check, while an Any parameter retains the tagged owner.
    fn document_parameter(
        &self,
        signature: &Signature,
        classes: &ClassInfo,
        types: &Types,
        index: usize,
        expected: Type,
        actual: Type,
    ) -> Type {
        let id = signature.id;
        // A shared mutable default needs a persistent owner in the
        // same layout as every supplied mapping. Do not change its ABI
        // based on one explicit argument.
        let native = expected == Type::JsonObject
            && signature.params[index].default.is_none()
            && documents::object_dict(types, actual);
        if (!native && !matches!(actual, documents::ANY | documents::MAP | documents::LIST))
            || !self.pending.borrow()[id]
                .document_parameters
                .contains(&index)
        {
            return expected;
        }
        let ty = match expected {
            Type::ObjectValue => documents::ANY,
            Type::JsonObject if native => actual,
            Type::JsonObject => documents::MAP,
            Type::List(_) => documents::LIST,
            _ => return expected,
        };
        if (ty == documents::MAP || native)
            && let Some(method) = signature.method
            && method.generated_initializer(classes.declarations)
            && let Some(field) = classes.declarations.definitions[method.class]
                .fields
                .iter()
                .position(|field| field.name == signature.params[index].name)
            && classes.fields[method.class][field] == Type::JsonObject
        {
            self.document_field(classes, method.class, field, ty);
        }
        if self.parameter(id, index) != Some(ty) {
            self.widen_parameter(id, index, ty);
        }
        ty
    }

    pub(super) fn len(&self) -> usize {
        self.pending.borrow().len()
    }

    fn unresolved(&self) -> bool {
        self.pending
            .borrow()
            .iter()
            .any(|value| !value.is_resolved())
    }

    fn update(&self, signature: &mut Signature) {
        let pending = self.pending.borrow();
        let inferred = &pending[signature.id];
        let writes = self.list_writes.borrow();
        for (index, (parameter, ty)) in signature
            .params
            .iter_mut()
            .zip(&inferred.params)
            .enumerate()
        {
            if let Some(&(prior, item)) = writes.get(&(signature.id, index))
                && matches!(
                    signature.parameter_declarations.get(index),
                    Some(ParameterOrigin::Inferred)
                )
            {
                Arc::make_mut(&mut signature.parameter_declarations)[index] =
                    ParameterOrigin::ListWrite { prior, item };
            }
            if let Some(ty) = ty {
                if parameter.ty == Type::NativeModule && *ty == Type::SourceModule
                    || parameter.ty == Type::JsonObject && parameter.ty != *ty
                {
                    signature.plain_source_signature = false;
                }
                if parameter.ty != *ty
                    && matches!(parameter.ty, Type::Union(_) | Type::Optional(_))
                    && matches!(ty, Type::Union(_) | Type::Optional(_))
                {
                    signature.plain_source_signature = false;
                    if matches!(ty, Type::Optional(_))
                        && let Some(default) = &mut parameter.default
                        && let ExprKind::Absent(_) = &default.kind
                    {
                        default.ty = *ty;
                    }
                }
                // A scalar default is an actual argument on omission, not
                // a constraint that silently converts every supplied value.
                if matches!(ty, Type::Union(_))
                    && let Some(default) = &mut parameter.default
                    && matches!(default.ty, Type::Int | Type::Float)
                {
                    signature.plain_source_signature = false;
                    *default = Expr {
                        ty: *ty,
                        kind: ExprKind::Builtin(Builtin::UnionInject, vec![default.clone()]),
                    };
                }
                parameter.ty = *ty;
                if *ty == documents::ANY
                    && let Some(default) = &mut parameter.default
                    && matches!(&default.kind, ExprKind::Builtin(Builtin::BoxValue, values)
                        if matches!(values.as_slice(), [value] if value.ty == Type::None))
                {
                    *default = documents::op(ir::DocumentOp::Null, documents::ANY, vec![]);
                }
                if *ty == documents::MAP
                    && let Some(default) = &mut parameter.default
                    && matches!(
                        &default.kind,
                        ExprKind::Builtin(Builtin::JsonEmptyObject, _)
                    )
                {
                    *default = documents::op(ir::DocumentOp::EmptyMap, documents::MAP, vec![]);
                }
                if matches!(ty, Type::Optional(_))
                    && let Some(default) = &mut parameter.default
                    && default.ty == Type::None
                {
                    *default = Expr {
                        ty: *ty,
                        kind: ExprKind::Absent(Box::new(default.clone())),
                    };
                }
            }
        }
        if let Some(returns) = inferred.returns {
            signature.returns = returns;
        }
    }

    /// Borrow the round's layout when applying the pending types cannot change it.
    /// A known parameter with a default may also need its default operand rewritten.
    fn updated_signature<'s>(&self, signature: &'s Signature) -> Cow<'s, Signature> {
        let pending = self.pending.borrow();
        let inferred = &pending[signature.id];
        if inferred.returns.is_none_or(|ty| ty == signature.returns)
            && inferred
                .params
                .iter()
                .zip(&signature.params)
                .all(|(ty, param)| ty.is_none_or(|ty| ty == param.ty && param.default.is_none()))
        {
            return Cow::Borrowed(signature);
        }
        let mut updated = signature.clone();
        self.update(&mut updated);
        Cow::Owned(updated)
    }

    pub(super) fn parameter(&self, id: usize, index: usize) -> Option<Type> {
        self.pending.borrow()[id].params[index]
    }

    pub(super) fn inferred_parameter(&self, id: usize, index: usize) -> bool {
        self.pending.borrow()[id].inferred_params[index]
    }

    /// An incompatible write constrains the original incoming list, never a copy.
    pub(super) fn demand_list_write(
        &self,
        id: usize,
        index: usize,
        prior: Type,
        item: Option<Type>,
        types: &Types,
    ) {
        let wide = types.list(Type::ObjectValue);
        if self.inferred_parameter(id, index)
            && self.parameter(id, index) == Some(prior)
            && prior != wide
        {
            if let Some(item) = item {
                self.list_writes
                    .borrow_mut()
                    .insert((id, index), (prior, item));
            }
            self.widen_parameter(id, index, wide);
        }
    }

    pub(super) fn inferred_return(&self, id: usize) -> bool {
        self.pending
            .borrow()
            .get(id)
            .is_some_and(|p| !matches!(p.discovery, ReturnDiscovery::Declared))
    }

    /// A checked call argument can request storage from an unannotated producer.
    /// Publishing the request once makes unsuccessful or recursive demands converge.
    pub(super) fn demand_list_return(
        &self,
        id: usize,
        actual: Type,
        expected: Type,
        consumer: Option<(usize, usize)>,
    ) {
        let mut pending = self.pending.borrow_mut();
        let producer = &mut pending[id];
        if matches!(producer.discovery, ReturnDiscovery::Declared) {
            return;
        }
        if producer.return_context_refused {
            if consumer.is_none() && producer.returns != Some(Type::Unrepresented) {
                producer.returns = Some(Type::Unrepresented);
                producer.discovery = ReturnDiscovery::Independent;
                drop(pending);
                self.layout_changed();
            }
            return;
        }
        if let Some(consumer) = consumer
            && !producer.return_context_consumers.contains(&consumer)
        {
            producer.return_context_consumers.push(consumer);
        }
        if producer.returns != Some(actual) || producer.return_context == Some(expected) {
            return;
        }
        producer.return_context = Some(expected);
        drop(pending);
        self.layout_changed();
    }

    /// A shared native return ABI cannot satisfy incompatible checked consumers.
    /// Release its context and place the inferred consumers requesting it. If
    /// the write is through an alias, the producer itself needs ordinary storage.
    fn refuse_list_return(&self, id: usize) {
        let mut pending = self.pending.borrow_mut();
        if pending[id].return_context_refused {
            return;
        }
        pending[id].return_context_refused = true;
        pending[id].return_context = None;
        if pending[id].return_context_consumers.is_empty() {
            pending[id].returns = Some(Type::Unrepresented);
            pending[id].discovery = ReturnDiscovery::Independent;
        }
        for (consumer, index) in std::mem::take(&mut pending[id].return_context_consumers) {
            pending[consumer].params[index] = Some(Type::Unrepresented);
        }
        drop(pending);
        self.layout_changed();
    }

    pub(super) fn learn_parameter(&self, id: usize, index: usize, ty: Type) -> Type {
        let mut pending = self.pending.borrow_mut();
        let slot = &mut pending[id].params[index];
        *slot.get_or_insert_with(|| {
            self.revision.set(self.revision.get() + 1);
            ty
        })
    }

    /// The default None establishes absence, not the payload type of supplied arguments.
    /// Other scalar defaults supply the initial parameter layout.
    pub(super) fn none_default(&self, id: usize, index: usize) -> bool {
        let pending = self.pending.borrow();
        pending[id].none_defaults.contains(&index) && pending[id].params[index] == Some(Type::None)
    }

    pub(super) fn widen_none_default(
        &self,
        id: usize,
        index: usize,
        value: Type,
        types: &Types,
    ) -> Type {
        let payload = types.payload(value).unwrap_or(value);
        if !matches!(
            payload,
            Type::Str | Type::Bytes | Type::Bool | Type::Int | Type::Float | Type::Class(_)
        ) && !types.is_plain_tuple(payload)
            && !self
                .generics
                .borrow()
                .get(&id)
                .is_some_and(|contract| contract.optional_callable(index, payload, types))
        {
            return Type::None;
        }
        let expected = types.optional(payload);
        self.widen_parameter(id, index, expected);
        expected
    }

    /// Discover the actual input type of closed keyword calls even when all
    /// written signatures have annotations. Python annotations do not reject None.
    pub(super) fn discover_packed_arguments(&self) {
        self.widened.set(true);
    }

    fn widen_parameter(&self, id: usize, index: usize, ty: Type) {
        // A nullable callback contract accepts an explicit None even
        // when that is already the default. Only new information can
        // invalidate inferred returns and schedule another round.
        if self.pending.borrow_mut()[id].params[index].replace(ty) != Some(ty) {
            self.layout_changed();
        }
    }

    pub(super) fn layout_changed(&self) {
        for function in &mut *self.pending.borrow_mut() {
            if !matches!(
                function.discovery,
                ReturnDiscovery::Declared | ReturnDiscovery::Independent
            ) {
                function.returns = None;
            }
        }
        self.widened.set(true);
        self.revision.set(self.revision.get() + 1);
    }

    /// A later call from a different subcommand replaces a child layout with
    /// its stable parent prefix. Revisit helpers whose result may pass it on.
    fn widen_namespace(&self, id: usize, index: usize, parent: Type, parsers: &argparse::Parsers) {
        let mut pending = self.pending.borrow_mut();
        pending[id].params[index] = Some(parent);
        for function in &mut *pending {
            if !matches!(function.discovery, ReturnDiscovery::Declared)
                && let (Some(Type::Class(child)), Type::Class(parent)) = (function.returns, parent)
                && parsers.child_of(child, parent)
            {
                function.returns = None;
            }
        }
        self.widened.set(true);
        self.revision.set(self.revision.get() + 1);
    }

    /// Revisit checked bodies after widening or before choosing a terminal diagnostic.
    fn revisit_checked_returns(&self) {
        for signature in self.pending.borrow_mut().iter_mut() {
            if matches!(
                signature.discovery,
                ReturnDiscovery::Waiting(_) | ReturnDiscovery::Checked
            ) {
                signature.discovery = ReturnDiscovery::Body;
            }
        }
    }

    /// Learn evidence from an expected callable, then answer the requested signature query.
    /// An ordinary call can use a known return while a first-class callable needs every parameter.
    fn lookup(
        &self,
        signature: &Signature,
        request: SignatureUse,
        checker: &Checker<'_>,
        range: TextRange,
    ) -> Result<Type, String> {
        let needs_parameters = matches!(request, SignatureUse::Callable { .. });
        if let SignatureUse::Callable {
            skip,
            expected: Some((params, returns)),
        } = request
        {
            if params.len() + skip != signature.params.len()
                && !(skip == 0
                    && signature.callable_defaults(params.len())
                    && !checker.classes.cached.contains_key(&signature.id))
            {
                return Err(error(
                    checker.source,
                    &range,
                    "function value does not match its Callable parameter count",
                ));
            }
            for (index, ty) in params.into_iter().enumerate() {
                let index = index + skip;
                self.expose_sequence(signature.id, index, ty, checker.types);
                self.learn_parameter(signature.id, index, ty);
            }
            let mut pending = self.pending.borrow_mut();
            if pending[signature.id].returns.is_none() {
                pending[signature.id].returns = Some(returns);
                self.revision.set(self.revision.get() + 1);
            }
        }
        let mut pending = self.pending.borrow_mut();
        let candidate = &mut pending[signature.id];
        candidate.used_as_value |= needs_parameters;
        let missing_callable_parameters =
            needs_parameters && candidate.params.iter().any(Option::is_none);
        candidate
            .returns
            .filter(|_| !missing_callable_parameters)
            .ok_or(Failure::Pending {
                dependency: Dependency::Signature {
                    id: signature.id,
                    missing_callable_parameters,
                },
                module: checker.module,
                range,
            })
    }

    pub(super) fn callable_signature<'s>(
        &self,
        signature: &'s Signature,
        skip: usize,
        expected: Option<(Vec<Type>, Type)>,
        checker: &Checker<'_>,
        site: &impl Ranged,
    ) -> Result<Cow<'s, Signature>, String> {
        self.lookup(
            signature,
            SignatureUse::Callable { skip, expected },
            checker,
            site.range(),
        )?;
        Ok(self.updated_signature(signature))
    }

    fn argument_conflict(
        &self,
        signature: &Signature,
        name: &str,
        graph: &SourceGraph,
    ) -> Option<Report> {
        let mut conflicts = self.argument_conflicts.borrow_mut();
        signature.params.iter().enumerate()
            .filter(|(_, param)| param.ty == Type::Unrepresented)
            .find_map(|(i, param)| {
                let (module, failure) = conflicts.remove(&(signature.id, i))?;
                Some(failure.map_message(|detail| format!(
                    "parameter '{}' of '{name}' needs one native type across calls ({detail}). Use the same type at every call or split the implementation", param.name
                )).terminal_in(graph, module).classified(Kind::UnsupportedRepresentation))
            })
    }

    fn inherited_methods(
        definitions: &[FunctionDefinition<'_>],
        classes: &ClassInfo,
    ) -> Vec<Vec<usize>> {
        let mut copies = HashMap::new();
        for (_, function, signature) in definitions {
            if let Some(method) = signature.method
                && method.kind(classes.declarations) == crate::classes::MethodKind::Instance
            {
                let class = &classes.declarations.definitions[method.class];
                let origin = (
                    class.method_origins[method.index],
                    function.node().name().as_str(),
                    function.range(),
                );
                copies
                    .entry(origin)
                    .or_insert_with(Vec::new)
                    .push(signature.id);
            }
        }
        copies.into_values().filter(|ids| ids.len() > 1).collect()
    }

    /// At a fixed point, fill only missing inputs with evidence shared by
    /// all called copies. Distinct receiver specializations stay independent.
    fn infer_inherited_parameters(&self, copies: &[Vec<usize>], input: MissingInput) -> bool {
        let mut pending = self.pending.borrow_mut();
        let defaults = matches!(input, MissingInput::NoneDefault);
        let missing = defaults.then_some(Type::None);
        let mut changed = false;
        for ids in copies {
            for index in 1..pending[ids[0]].params.len() {
                if defaults && !pending[ids[0]].none_defaults.contains(&index) {
                    continue;
                }
                let mut known = ids
                    .iter()
                    .filter_map(|&id| pending[id].params[index])
                    .filter(|&ty| Some(ty) != missing);
                let Some(first) = known.next() else { continue };
                if defaults && !matches!(first, Type::Optional(_)) || known.any(|ty| ty != first) {
                    continue;
                }
                for &id in ids {
                    if pending[id].params[index] == missing {
                        pending[id].params[index] = Some(first);
                        changed = true;
                    }
                }
            }
        }
        changed
    }

    /// Stops when every signature is concrete, or no new type evidence is available.
    /// A slot can widen from a command to its common namespace only once.
    #[expect(
        clippy::too_many_arguments,
        reason = "the caller reuses the entry statements for lowering and owns the signature and layout tables"
    )]
    pub fn solve(
        &mut self,
        graph: &SourceGraph,
        entry_statements: ast::Suite<'_>,
        owners: &[DefinitionId],
        definitions: &mut [FunctionDefinition<'_>],
        signatures: &mut HashMap<DefinitionId, Signature>,
        classes: &mut ClassInfo,
        types: &Types,
    ) -> std::result::Result<(), Report> {
        // A chain of wrappers may be declared in any order. Each successful
        // round replaces at least one erased formal with a fixed selector.
        while self.forward_selectors(graph, owners, definitions, signatures, classes, types) {}
        self.attribute_selectors(graph, owners, definitions, signatures, types);
        self.predicate_parameters(graph, owners, definitions, signatures, types);
        while self.forward_stream_results(graph, owners, definitions, signatures, classes, types) {}
        self.stream_tuple_results(graph, owners, definitions, signatures, classes, types);
        self.stream_callback_parameters(graph, owners, definitions, signatures, types);
        self.source_module_inputs(graph, owners, definitions, signatures, types);
        self.guarded_stream_inputs(graph, owners, definitions, signatures, classes, types);
        // A constructor can be passed a class where it accepts a one-argument
        // callable. Discover the actual storage before lowering any body.
        let constructor_inputs = classes.methods.iter().any(|methods| {
            methods.get("__init__").is_some_and(|init| {
                init.params
                    .iter()
                    .any(|param| types.unary_object_callback(param.ty))
            })
        });
        // IO[Any] is a tagged native stream, including after typing.cast.
        // A helper's annotated stream parameter can retain that tag when a
        // wider caller supplies it. Its entire body is rechecked on both arms.
        let stream_inputs = definitions
            .iter()
            .any(|(_, _, signature)| signature.params.iter().any(|p| types.is_io_union(p.ty)))
            && definitions.iter().any(|(_, _, signature)| {
                signature.method.is_none()
                    && signature.params.iter().any(|p| {
                        p.default.is_none() && matches!(p.ty, Type::TextIO | Type::BinaryIO)
                    })
            });
        let stream_inputs = stream_inputs
            || definitions.iter().any(|(_, _, sig)| {
                sig.params.iter().any(|p| {
                    types
                        .stream_records(types.payload(p.ty).unwrap_or(p.ty))
                        .is_some()
                })
            });
        // A fully annotated function may be called with a linked source
        // module. Inspect callers before selecting a native module registry.
        let module_inputs = definitions.iter().any(|(_, _, sig)| {
            sig.method.is_none()
                && sig
                    .params
                    .iter()
                    .any(|p| types.payload(p.ty).unwrap_or(p.ty) == Type::NativeModule)
        });
        // Even with no mapping in a function signature a fully typed
        // wrapper can mutate an alias loaded from a record field.
        let mapping_fields = classes
            .fields
            .iter()
            .any(|fields| fields.contains(&Type::JsonObject));
        // Even an entirely annotated graph may write an ancestor
        // into an optional slot initially declared with a subclass.
        let record_fields = classes.has_record_store_candidates();
        // An annotated client can be the only writer of a late
        // attribute. Its return signature may be complete before any
        // concrete store supplies the field's layout. Run discovery
        // once even when no parameter or return is outstanding.
        let late_attributes =
            classes
                .declarations
                .definitions
                .iter()
                .enumerate()
                .any(|(id, class)| {
                    !class.fixed_slots
                        && class
                            .pending_slots
                            .iter()
                            .any(|name| !classes.setup_fields[id].contains_key(name))
                });
        if constructor_inputs
            || stream_inputs
            || module_inputs
            || mapping_fields
            || record_fields
            || late_attributes
        {
            self.widened.set(true);
        }
        // A subclass can supply the only payload for a defining initializer's
        // None default. Wait for direct calls to settle before sharing it.
        let inherited_defaults = if self.widened.get() && classes.pending_field().is_some() {
            Self::inherited_methods(definitions, classes)
                .into_iter()
                .filter(|ids| {
                    let method = definitions[ids[0]].2.method.unwrap();
                    let class = &classes.declarations.definitions[method.class];
                    class.initializer == Some(method.index)
                        && !self.pending.borrow()[ids[0]].none_defaults.is_empty()
                        && class.fields.iter().any(|field| {
                            matches!(field.ty, crate::classes::FieldType::InitialStore(_))
                        })
                })
                .collect::<Vec<_>>()
        } else {
            Vec::new()
        };
        // A dict[str, Any] declaration describes both live Python
        // mappings and parsed objects. An annotated wrapper or a
        // function returning such a mapping may supply the only owner
        // that determines the callee's concrete representation.
        for (module, function, signature) in definitions.iter() {
            if signature.returns == Type::JsonObject
                && let Some(annotation) = function.node().returns()
            {
                self.map_returns.insert(
                    signature.id,
                    TypeDeclaration {
                        module: *module,
                        annotation: annotation.range(),
                    },
                );
            }
        }
        let mapping_inputs = mapping_fields
            || self.mapping_displays.get()
            || definitions.iter().any(|(_, _, signature)| {
                signature.returns == Type::JsonObject
                    || signature
                        .params
                        .iter()
                        .any(|param| param.ty == Type::JsonObject)
            });
        let sources = (|| {
            // A fully annotated wrapper can still supply the only concrete
            // class argument to an initializer in its body.
            if constructor_inputs
                || stream_inputs
                || module_inputs
                || mapping_inputs
                || record_fields
            {
                return None;
            }
            let pending = self.pending.borrow();
            let mut inputs = HashSet::new();
            let mut callers = HashSet::new();
            // A declared Sequence still depends on its callers for the
            // actual container. A known return annotation on the caller
            // must not exempt its argument sites from discovery.
            let sequences = self.sequence_parameters.borrow();
            for (module, function, signature) in &*definitions {
                let state = &pending[signature.id];
                if state.none_defaults.is_empty()
                    && !state.inferred_params.contains(&true)
                    && (sequences.is_empty()
                        || !(0..state.params.len())
                            .any(|index| sequences.contains_key(&(signature.id, index))))
                {
                    continue;
                }
                let owner = owners[signature.id];
                if *module != graph.entry
                    || signature.method.is_some()
                    || graph.modules[*module]
                        .bindings
                        .get(function.node().name().as_str())
                        != Some(&Binding::Definition(owner))
                {
                    return None;
                }
                inputs.insert(owner);
                callers.insert(function.start());
            }
            if inputs.is_empty() {
                return Some(callers);
            }
            let mut names = HashSet::new();
            for (id, module) in graph.modules.iter().enumerate() {
                if id != graph.entry && !module.bundled {
                    return None;
                }
                for (name, binding) in &module.bindings {
                    match binding {
                        Binding::Module(module) if *module == graph.entry => return None,
                        Binding::Definition(def) if inputs.contains(def) => {
                            if id != graph.entry {
                                return None;
                            }
                            names.insert(name.as_str());
                        }
                        _ => {}
                    }
                }
            }
            let original = callers.len();
            let identifies =
                |expr: ast::Expr<'_>| expr.as_name_expr().is_some_and(|n| names.contains(n.id()));
            let suite = graph.modules[graph.entry].parsed.suite();
            for (index, statement) in suite.iter().enumerate() {
                let observed = if let ast::StmtKind::FunctionDef(f) = statement.classify() {
                    f.type_params().is_some()
                        || imre_ast::function_definition_expressions(f)
                            .chain(
                                super::parameter_annotations(f.parameters(), f.returns())
                                    .map(|(_, value)| value),
                            )
                            .any(|value| ast::helpers::any_over_expr(value, &identifies))
                } else {
                    local_functions::reads_function_value(
                        suite.slice(index..=index),
                        identifies,
                        None,
                        |_| false,
                    )
                };
                if observed {
                    return None;
                }
            }
            graph
                .session
                .module_function_readers(graph.entry, &names, |function| {
                    if local_functions::reads_function_value(
                        function.body(),
                        identifies,
                        None,
                        |_| true,
                    ) {
                        return false;
                    }
                    callers.insert(function.start());
                    true
                })?;
            (callers.len() > original).then_some(callers)
        })();
        let mut first_open_return = sources.as_ref().filter(|_| !late_attributes).map(|_| 0);
        let argument_sources = sources.as_ref().filter(|callers| !callers.is_empty());
        // Origins of captured lists are fixed by the declaration. Keep
        // just these edges across rounds, never a provisional layout or
        // a module slot from a previous initialization.
        let mut captures = Vec::new();
        for signature in signatures.values() {
            for (index, owner) in signature.module_lists() {
                captures.push((signature.id, index, owner));
            }
        }
        loop {
            let widened = self.widened.replace(false);
            let signatures_settled = !self.unresolved();
            let pending_field = classes.pending_field();
            let pending_items = classes
                .producer_items
                .values()
                .any(|item| matches!(item, native_generators::Item::Pending));
            if pending_field.is_some() || pending_items {
                // A settled __init__ return does not imply settled stores.
                first_open_return = None;
            }
            if !widened
                && signatures_settled
                && !pending_items
                && pending_field.is_none()
                && inherited_defaults.is_empty()
            {
                break;
            }
            if widened {
                if self.revision.get() != 0 {
                    first_open_return = None;
                }
                self.revisit_checked_returns();
            }
            let mut skipped = false;
            for (_, _, signature) in definitions.iter_mut() {
                self.update(signature);
            }
            for signature in signatures.values_mut() {
                self.update(signature);
            }
            for (_, signature) in classes.delegated_rows.values_mut() {
                self.update(signature);
            }
            for signature in classes.buffer_calls.values_mut() {
                self.update(signature);
            }
            for methods in classes.methods.iter_mut().chain(&mut classes.setters) {
                for signature in methods.values_mut() {
                    self.update(signature);
                }
            }
            let before = self.revision.get();
            let class_globals = classes.declarations.has_class_values(graph.entry)
                || calls::has_entry_defaults(types, graph, signatures);
            let helpers = Helpers::new(self.len() + graph.initializer_helpers(class_globals));
            let globals = ModuleValues::default();
            let mut errors = Vec::new();
            let mut completed_calls = classes.nonreturning_functions.clone();
            let mut conflicting_returns = None;
            for (module, range) in graph.initializers(class_globals) {
                let mut checker = Checker::new(
                    graph, module, signatures, classes, types, &helpers, &globals,
                );
                checker.inference = Some(self);
                if let Err(diagnostic) = Initialization::lower(checker, range, false) {
                    errors.push((module, diagnostic));
                }
            }
            // A captured list may itself be the result of a function call.
            // Wait for its initializer to settle instead of guessing a
            // layout from the first explicit argument or copying a slot
            // number between independent inference rounds.
            for &(id, index, owner) in &captures {
                if let Some(ty) = globals.settled_type(owner) {
                    self.learn_parameter(id, index, ty);
                }
            }
            for (module, function, signature) in definitions.iter() {
                let physical = matches!(function, Declaration::Parsed(_));
                let function = function.node();
                if graph.modules[*module].archive.is_some() {
                    continue; // Native declarations must be fully annotated.
                }
                // The call binder transfers mutable document layouts to their fields.
                // The final body checker owns the generated parameter stores.
                if signature
                    .method
                    .is_some_and(|method| method.generated_initializer(classes.declarations))
                {
                    continue;
                }
                let (ready, infer_return, retrying, document_return) = {
                    let signatures = self.pending.borrow();
                    if let Some(slot) = &mut first_open_return
                        && !self.widened.get()
                    {
                        while *slot < signatures.len() && signatures[*slot].returns.is_some() {
                            *slot += 1;
                        }
                        // The final body check owns settled functions and methods.
                        if signatures[signature.id].returns.is_some()
                            && argument_sources.is_none_or(|sources| {
                                *module == graph.entry
                                    && physical
                                    && !sources.contains(&function.start())
                            })
                            && signature.plain_source_signature
                            && !graph.session.is_generator_definition(*module, function)
                        {
                            skipped |= argument_sources.is_some() || *slot < signatures.len();
                            continue;
                        }
                    }
                    let pending = &signatures[signature.id];
                    let skip = match pending.discovery {
                        ReturnDiscovery::Independent => continue,
                        ReturnDiscovery::Waiting(callee) => {
                            signatures[callee as usize].returns.is_none()
                        }
                        ReturnDiscovery::Checked => true,
                        _ => false,
                    };
                    if skip && !self.widened.get() {
                        skipped = true;
                        continue;
                    }
                    (
                        pending.params.iter().all(Option::is_some),
                        pending.returns.is_none(),
                        matches!(pending.discovery, ReturnDiscovery::Waiting(_)),
                        pending.document_return,
                    )
                };
                if !ready {
                    continue;
                }
                // The round already updated each signature. Earlier calls can refine its inputs.
                let updated;
                let signature = if self.revision.get() == before {
                    signature
                } else {
                    updated = self.updated_signature(signature);
                    updated.as_ref()
                };
                let discover_returns = infer_return || document_return.is_some();
                let mut checker = Checker::new(
                    graph, *module, signatures, classes, types, &helpers, &globals,
                );
                checker.nonreturning_functions = &completed_calls;
                globals.provisional_return.set(false);
                checker.inference = Some(self);
                checker.discover_document_return = document_return;
                checker.inferred_returns = discover_returns.then(Vec::new);
                checker.inferred_return_context =
                    self.pending.borrow()[signature.id].return_context;
                let statements = checker.function_statements(function);
                let mut superseded_returns = false;
                let mut checked_call_cannot_return = false;
                let result = (|| {
                    checker.bind_function_signature(function, signature, |_| {})?;
                    checker.collect_local_definitions(statements)?;
                    let statements = if infer_return {
                        self.generics
                            .borrow()
                            .get(&signature.id)
                            .and_then(|contract| contract.absent_return(signature, statements))
                            .unwrap_or(statements)
                    } else {
                        statements
                    };
                    let falls_through =
                        checker.lower_suite(statements, None, Suite::Function(function))?;
                    // An outstanding call cannot establish an implicit return, even
                    // when checking subsequent statements reached the end of the body.
                    if matches!(
                        *checker.unrepresented.borrow(),
                        Some(Failure::Pending { .. })
                    ) {
                        return Ok(());
                    }
                    checked_call_cannot_return =
                        checker.checked_call_cannot_return(function, falls_through);
                    if let Some(document) = checker.discover_document_return {
                        let returns = checker.inferred_returns.take().unwrap();
                        if !falls_through
                            && let Some(&(layout, _)) = returns.first()
                            && (layout == document
                                || document == documents::MAP
                                    && documents::object_dict(types, layout))
                            && returns.iter().all(|&(ty, _)| ty == layout)
                        {
                            let mut pending = self.pending.borrow_mut();
                            pending[signature.id].returns = Some(layout);
                            pending[signature.id].document_return = None;
                            drop(pending);
                            self.layout_changed();
                        }
                    } else if let Some(mut returns) = checker.inferred_returns.take() {
                        superseded_returns =
                            !falls_through && !returns.is_empty() && !checker.explicit_return;
                        if falls_through || returns.is_empty() {
                            returns.push((Type::None, function.name().range()));
                        }
                        contextualize_empty_lists(checker.types, function, &mut returns);
                        // A Python result can also hold every concrete returning branch.
                        let mut ty = if returns.iter().any(|&(ty, _)| ty == Type::Unrepresented) {
                            Type::Unrepresented
                        } else {
                            returns[0].0
                        };
                        for &(other, site) in &returns[1..] {
                            let Some(joined) = types
                                .join_results(ty, other)
                                .or_else(|| classes.parsers.common_namespace(ty, other))
                            else {
                                conflicting_returns.get_or_insert_with(|| {
                                    let (first, prior) = returns
                                        .iter()
                                        .copied()
                                        .find(|(ty, _)| *ty != Type::None)
                                        .unwrap_or(returns[0]);
                                    let mut diagnostic = phase::diagnostic(
                                        format!(
                                            "incompatible return types in `{}`",
                                            function.name()
                                        ),
                                        Annotation::primary(checker.source.span(&site)).message(
                                            format!("returns `{}`", checker.type_name(other)),
                                        ),
                                    );
                                    diagnostic.annotate(
                                        Annotation::secondary(checker.source.span(&prior)).message(
                                            format!(
                                                "previously returned `{}`",
                                                checker.type_name(first)
                                            ),
                                        ),
                                    );
                                    diagnostic.help("return a consistent type on every path");
                                    Report::new(diagnostic)
                                        .classified(Kind::ReturnType)
                                        .in_module(graph, *module)
                                });
                                return Ok(());
                            };
                            ty = joined;
                        }
                        self.pending.borrow_mut()[signature.id].returns = Some(ty);
                        self.revision.set(self.revision.get() + 1);
                    }
                    Ok::<_, Failure>(())
                })();
                // A later round can select a different operand if this body used a provisional return.
                let settled_return_inputs = !globals.provisional_return.get();
                let mut result = checker.finish_region(result);
                if let Err(diagnostic) = &mut result {
                    // An invalid operand does not give a procedure a different return type.
                    // Let the ordinary binder report the same body as an explicit -> None.
                    if infer_return
                        && matches!(diagnostic, Failure::Diagnostic(report) if report.exact_operand().is_some())
                        && !function.is_async()
                        && !imre_ast::code_flags::is_generator(function.body())
                    {
                        let exits = crate::analysis::explicit_returns(function);
                        if exits
                            .iter()
                            .all(|ret| ret.value().is_none_or(|e| e.is_none_literal_expr()))
                            && (graph.session.call_may_return_implicitly(*module, function)
                                || graph.session.has_reachable_return(*module, &exits))
                        {
                            self.pending.borrow_mut()[signature.id].returns = Some(Type::None);
                            self.revision.set(self.revision.get() + 1);
                        }
                    }
                }
                let item = checker.generator_item;
                if let Err(diagnostic) = result {
                    if let Failure::Pending {
                        dependency: Dependency::Signature { id: callee, .. },
                        ..
                    } = &diagnostic
                        && infer_return
                        && settled_return_inputs
                        && {
                            let pending = self.pending.borrow();
                            pending[*callee].returns.is_none()
                                && !pending[signature.id].inferred_params.contains(&true)
                                && pending[*callee].params.iter().all(Option::is_some)
                        }
                        && let Ok(callee) = u32::try_from(*callee)
                    {
                        self.pending.borrow_mut()[signature.id].discovery =
                            ReturnDiscovery::Waiting(callee);
                    }
                    errors.push((*module, diagnostic));
                } else {
                    if infer_return
                        && settled_return_inputs
                        && signature.params.is_empty()
                        && self.pending.borrow()[signature.id]
                            .returns
                            .is_some_and(|ty| {
                                ty == Type::None || ty.builtin_scalar_name().is_some()
                            })
                        && checker.calls.is_empty()
                        && checker.binding_reads.borrow().is_empty()
                        && graph.session.function_uses_fixed_names(
                            *module,
                            function,
                            false,
                            |name| {
                                exception_kind(name).is_some()
                                    && !graph.modules[*module].bindings.contains_key(name)
                            },
                        )
                    {
                        self.pending.borrow_mut()[signature.id].discovery =
                            ReturnDiscovery::Independent;
                    } else if retrying && settled_return_inputs {
                        self.pending.borrow_mut()[signature.id].discovery =
                            ReturnDiscovery::Checked;
                    }
                    if superseded_returns
                        && !graph.session.call_may_return_implicitly(*module, function)
                    {
                        classes.nonreturning_functions.insert(signature.id);
                    }
                    if checked_call_cannot_return {
                        completed_calls.insert(signature.id);
                    }
                }
                // A recursive call can block later iteration. The type of
                // a yield reached before that call is already known, and
                // can unblock the recursive consumer in the next round.
                if let Some(item @ native_generators::Item::Known(_)) = item
                    && let Some(stored @ native_generators::Item::Pending) =
                        classes.producer_items.get_mut(&signature.id)
                {
                    *stored = item;
                    self.revision.set(self.revision.get() + 1);
                }
            }
            // A changed round with only resolved return slots has no input or layout
            // left to learn from the entry. Its ordinary check can own these operations.
            let entry_callable = if argument_sources.is_none()
                && first_open_return == Some(self.len())
                && self.revision.get() != before
                && !self.widened.get()
            {
                None
            } else {
                let mut checker = Checker::new(
                    graph,
                    graph.entry,
                    signatures,
                    classes,
                    types,
                    &helpers,
                    &globals,
                );
                checker.inference = Some(self);
                checker.module_scope = true;
                checker.plan_named_generators(entry_statements);
                checker.nonreturning_functions = &completed_calls;
                let result = checker.lower_block(entry_statements, None);
                let result = checker.finish_region(result);
                match result {
                    Err(Failure::Pending {
                        dependency:
                            Dependency::Signature {
                                id: signature,
                                missing_callable_parameters: true,
                            },
                        ..
                    }) => Some(signature),
                    Err(diagnostic) => {
                        errors.push((graph.entry, diagnostic));
                        None
                    }
                    Ok(_) => None,
                }
            };
            if self.revision.get() == before
                && self.field_updates.borrow().is_empty()
                && self.infer_inherited_parameters(&inherited_defaults, MissingInput::NoneDefault)
            {
                self.layout_changed();
            }
            self.apply_field_updates(classes, graph)?;
            // First propagate existing document owners, including fields
            // learned at the end of the previous round. A store in the
            // callee also requests a writable mapping, but this request
            // alone cannot choose native dictionary storage ahead of a
            // caller's mutable JSON alias. Only default unclaimed formals
            // at a fixed point, and keep shared defaults in their own ABI.
            if mapping_inputs && self.revision.get() == before {
                for (_, _, signature) in definitions.iter() {
                    for (index, param) in signature.params.iter().enumerate() {
                        if param.ty == Type::JsonObject
                            && param.default.is_none()
                            && let Some(owner) = signature.parameter_declaration(index)
                            && types.writable_map(owner.module, owner.annotation.start().to_u32())
                            && self.parameter(signature.id, index) == Some(Type::JsonObject)
                        {
                            self.widen_parameter(
                                signature.id,
                                index,
                                types.dict(Type::Str, Type::ObjectValue),
                            );
                        }
                    }
                }
            }
            // Initializers run before body discovery. Their first pending call
            // can hide a later argument that widens a None default, even in
            // the round that learns the last outstanding return. Replay those
            // callers with the new signatures before declaring convergence.
            if self.revision.get() != before
                && !self.unresolved()
                && errors
                    .iter()
                    .any(|(_, error)| matches!(error, Failure::Pending { .. }))
            {
                self.widened.set(true);
            }
            if self.revision.get() == before {
                // Reproduce the canonical diagnostic pass if discovery stalls.
                if skipped && self.unresolved() {
                    first_open_return = None;
                    self.revisit_checked_returns();
                    continue;
                }
                if pending_field.is_none() && conflicting_returns.is_none() && !self.unresolved() {
                    break;
                }
                // Default only after concrete callers have had a chance to
                // constrain these slots.
                for (id, index) in self.empty_list_arguments.take() {
                    self.learn_parameter(id, index, Type::ListInt);
                }
                if !graph.reachable_only() {
                    for (module, function, signature) in &*definitions {
                        if graph.modules[*module]
                            .path_input_default(function.node().name().as_str())
                            && !self.pending.borrow()[signature.id].used_as_value
                        {
                            self.learn_parameter(signature.id, 0, Type::Str);
                            if signature.params.len() == 2 {
                                self.learn_parameter(signature.id, 1, types.var_tuple(Type::Str));
                            }
                        }
                    }
                }
                if self.revision.get() != before {
                    continue;
                }
                let mut reports = errors
                    .into_iter()
                    .filter_map(|(module, failure)| match failure {
                        Failure::Diagnostic(report) => Some(report.in_module(graph, module)),
                        Failure::Pending { .. } => None,
                    })
                    .collect::<Vec<_>>();
                if let Some(report) = conflicting_returns {
                    return Err(report.with_following(reports.into_iter()));
                }
                if let Some(index) = reports
                    .iter()
                    .position(|report| !report.kind.is_representation())
                {
                    let primary = reports.remove(index);
                    return Err(primary.with_following(reports.into_iter()));
                }
                let inherited = Self::inherited_methods(definitions, classes);
                if self.infer_inherited_parameters(&inherited, MissingInput::Uncalled) {
                    continue;
                }
                let mut reports = reports.into_iter();
                if let Some(primary) = reports.next() {
                    return Err(primary.with_following(reports));
                }
                if let Some(slot) = pending_field {
                    // A conflict explains why the defining store has no type.
                    if let Some(init) = classes.methods[slot.0].get("__init__")
                        && let Some(conflict) = self.argument_conflict(
                            init,
                            &classes.declarations.definitions[slot.0].name,
                            graph,
                        )
                    {
                        return Err(conflict);
                    }
                    return Err(classes.unresolved_field(graph, slot));
                }
                let pending = self.pending.borrow();
                // The entry's callable read already resolved a declaration. Use its
                // binder diagnostic before consulting unrelated unsolved signatures.
                let selected = entry_callable.map(|id| &definitions[id]);
                for (module, function, signature) in selected.into_iter().chain(definitions.iter())
                {
                    let Some(unresolved) = pending[signature.id].unresolved(
                        graph,
                        *module,
                        function.node(),
                        signature,
                    ) else {
                        continue;
                    };
                    return Err(unresolved);
                }
                unreachable!("an unresolved signature has a missing parameter or return");
            }
        }
        for (_, _, signature) in definitions.iter_mut() {
            self.update(signature);
        }
        for signature in signatures.values_mut() {
            self.update(signature);
        }
        for (_, signature) in classes.delegated_rows.values_mut() {
            self.update(signature);
        }
        for signature in classes
            .buffer_calls
            .values_mut()
            .chain(classes.super_methods.values_mut())
        {
            self.update(signature);
        }
        for methods in classes.methods.iter_mut().chain(&mut classes.setters) {
            for signature in methods.values_mut() {
                self.update(signature);
            }
        }
        // The analysis marker has no native representation and must never escape to IR.
        for (module, function, signature) in definitions.iter() {
            for parameter in &signature.params {
                if parameter.ty == Type::Unrepresented {
                    if let Some(conflict) =
                        self.argument_conflict(signature, function.node().name().as_str(), graph)
                    {
                        return Err(conflict);
                    }
                    return Err(graph.modules[*module].diagnostic(&function.node().name(), &format!(
                        "parameter '{}' of '{}' needs a single concrete type across calls. Use one type for all callers or split the function",
                        parameter.name, function.node().name()
                    )).classified(Kind::UnsupportedRepresentation));
                }
            }
            if signature.returns == Type::Unrepresented {
                return Err(graph.modules[*module].diagnostic(&function.node().name(), &format!(
                    "cannot infer a fixed return type for '{}'. Return one concrete type on all paths or use an optional T | None", function.node().name()
                )).classified(Kind::UnsupportedRepresentation));
            }
        }
        Ok(())
    }
}

impl Checker<'_> {
    /// A method's round-start layout remains usable while its return is being inferred.
    pub(super) fn published_return(&self, signature: &Signature) -> Type {
        if let Some(inference) = self.inference
            && inference.pending.borrow()[signature.id].returns != Some(signature.returns)
        {
            self.globals.provisional_return.set(true);
        }
        signature.returns
    }

    /// A call can supply a value only if its checked body has a normal exit.
    pub(super) fn checked_call_cannot_return(
        &self,
        function: ast::StmtFunctionDef<'_>,
        falls: bool,
    ) -> bool {
        if falls || self.explicit_return {
            return false;
        }
        if !self
            .graph
            .session
            .call_may_return_implicitly(self.module, function)
        {
            return true;
        }
        // The semantic index leaves reachability after a call conditional.
        // An eager function ending in the resolved sys.exit cannot fall through.
        let exit = function
            .body()
            .last()
            .and_then(ast::Stmt::as_expr_stmt)
            .and_then(|stmt| stmt.value().as_call_expr())
            .and_then(|call| self.resolve(call.func()));
        exit == Some(Binding::Intrinsic(Intrinsic::SysExit))
            && !function.is_async()
            && !imre_ast::code_flags::is_generator(function.body())
    }

    pub(super) fn terminating_call(&self, value: &Expr) -> bool {
        let id = match &value.kind {
            ExprKind::Call(id, _) => id,
            ExprKind::Invoke { args, .. } => match &args.site {
                ir::CallSite::SavedFunction(_, id) => id,
                _ => return false,
            },
            _ => return false,
        };
        self.nonreturning_functions.contains(id)
    }

    /// A nested eager call can end its argument scope with the same checked
    /// transfer. Its result slot is reached only if that last operand returns.
    pub(super) fn terminating_operand(&self, mut value: &Expr) -> bool {
        while let ExprKind::Scope { body, .. } = &value.kind
            && let Some(Statement::Expr(last)) = body.last()
        {
            value = last;
        }
        self.terminating_call(value)
    }

    /// Pass a storage requirement through an already checked direct argument.
    /// The list itself is never coerced between mutable representations.
    fn constrain_list_argument(
        &self,
        inference: &Inference,
        consumer: usize,
        index: usize,
        site: ast::Expr<'_>,
        actual: Type,
        expected: Type,
    ) -> Type {
        if !inference.inferred_parameter(consumer, index) {
            return expected;
        }
        let wide = self.types.list(Type::ObjectValue);
        if actual == wide
            && expected != wide
            && self
                .types
                .element(expected)
                .is_some_and(|item| self.object_value_supported(item))
        {
            inference.widen_parameter(consumer, index, wide);
            return wide;
        }
        if expected == wide
            && actual != wide
            && self
                .types
                .element(actual)
                .is_some_and(|item| self.object_value_supported(item))
            && let ast::ExprKind::Call(call) = site.classify()
            && let Some(Binding::Definition(definition)) = self.resolve(call.func())
            && let Some(producer) = self.functions.get(&definition)
        {
            if inference.pending.borrow()[producer.id].return_context_refused {
                inference.widen_parameter(consumer, index, Type::Unrepresented);
                return Type::Unrepresented;
            }
            inference.demand_list_return(producer.id, actual, expected, Some((consumer, index)));
        }
        expected
    }

    /// One fixed producer ABI cannot satisfy a declared narrow consumer and a
    /// separate consumer's wider mutable storage requirement.
    fn conflicting_list_argument(
        &self,
        inference: &Inference,
        site: ast::Expr<'_>,
        actual: Type,
        expected: Type,
    ) -> bool {
        if actual == self.types.list(Type::ObjectValue)
            && expected != actual
            && self.types.element(expected).is_some()
            && let ast::ExprKind::Call(call) = site.classify()
            && let Some(Binding::Definition(definition)) = self.resolve(call.func())
            && let Some(producer) = self.functions.get(&definition)
            && inference.pending.borrow()[producer.id].return_context == Some(actual)
        {
            inference.refuse_list_return(producer.id);
            true
        } else {
            false
        }
    }

    /// A complete call can witness the violation for its own callback only
    /// when the inner invocation and its operands are independent of callers.
    pub(super) fn forwarded_declaration(
        &self,
        call: ast::ExprCall<'_>,
        index: usize,
        item: Type,
    ) -> Option<TypeDeclaration> {
        let inference = self.inference?;
        let callbacks = inference.callback_arguments.borrow();
        if callbacks.is_empty()
            || !call
                .arguments()
                .args()
                .iter()
                .all(ast::Expr::is_literal_expr)
        {
            return None;
        }
        let parameter = self
            .graph
            .session
            .operand_types(self.module)
            .unconditional_parameter(call.func())?;
        let id = (*callbacks.get(&(self.module, parameter))?)?;
        self.functions
            .values()
            .find(|f| f.id == id)?
            .positional_declaration(index, item, call.arguments().args().len())
    }

    pub(super) fn source_call(
        &mut self,
        call: ast::ExprCall<'_>,
        signature: &Signature,
        receiver: Option<Expr>,
        skip: usize,
    ) -> Result<Expr, String> {
        // Python cache keys preserve the spelling and order of keyword
        // arguments. Elide the names only if every call uses one shape.
        if self.classes.cached.contains_key(&signature.id)
            && !call
                .arguments()
                .keywords()
                .iter()
                .map(|kw| kw.arg().as_ref().map(|name| name.as_str()))
                .eq(signature
                    .params
                    .iter()
                    .filter(|p| p.kind == ParameterKind::KeywordOnly)
                    .map(|p| Some(p.name.as_str())))
        {
            return Err(error(
                self.source,
                &call,
                "cached calls require positional arguments followed by keyword-only arguments in declaration order",
            ));
        }
        let mut scope = calls::ArgumentScope::default();
        let direct = receiver.is_none() && skip == 0;
        let args = self.source_arguments(
            call,
            signature,
            receiver,
            skip,
            (calls::starred(call)
                || calls::named_mapping(call, &signature.params[skip..]).is_some()
                || signature.params.iter().any(|p| {
                    matches!(p.kind, ParameterKind::Variadic | ParameterKind::KeywordRest)
                }))
            .then_some(&mut scope),
            direct,
        )?;
        let args = match args {
            ControlFlow::Continue(args) => args,
            ControlFlow::Break(stop) => return Ok(scope.finish(stop)),
        };
        if direct
            && self.module_scope
            && let Some(inference) = self.inference
        {
            inference.observe_callbacks(self, call, signature, &args);
        }
        let ty = self.enter_source_call(&call, signature)?;
        self.globals
            .missing_bindings
            .borrow_mut()
            .remove(&signature.id);
        let args = self.warn_forwarded_call(signature, call, args, &mut scope);
        Ok(scope.finish(self.call_value(signature, ty, args)))
    }

    pub(super) fn bind_source(
        &mut self,
        call: ast::ExprCall<'_>,
        signature: &Signature,
        receiver: Option<Expr>,
        skip: usize,
        scope: Option<&mut calls::ArgumentScope>,
    ) -> Result<(Type, ir::CallArgs), String> {
        let args = self
            .source_arguments(call, signature, receiver, skip, scope, false)?
            .continue_value()
            .expect("this caller owns the loaded receiver");
        Ok((self.enter_source_call(&call, signature)?, args))
    }

    /// The caller needs the return layout only after evaluating its arguments.
    pub(super) fn enter_source_call(
        &mut self,
        call: &impl Ranged,
        signature: &Signature,
    ) -> Result<Type, String> {
        let returned = match self.inference {
            Some(inference) => {
                inference.lookup(signature, SignatureUse::Return, self, call.range())
            }
            None => Ok(signature.returns),
        };
        self.calls.insert(signature.id);
        returned
    }

    fn source_arguments(
        &mut self,
        call: ast::ExprCall<'_>,
        signature: &Signature,
        receiver: Option<Expr>,
        skip: usize,
        scope: Option<&mut calls::ArgumentScope>,
        direct: bool,
    ) -> Result<ControlFlow<Expr, ir::CallArgs>, String> {
        // CPython's accelerated stat functions take an unsigned mode_t through
        // the index protocol. A boolean argument must reach their integer body
        // as 0 or 1; ordinary annotated Python functions retain their own types.
        let binding = self.resolve(call.func());
        let stat_mode = matches!(binding, Some(Binding::Definition(id))
            if self.graph.modules[id.module].is_bundled("stat"));
        // Only a bound input reaches dedent's runtime error. Malformed calls
        // retain the ordinary argument checker and its first source diagnostic.
        let dedent = matches!(binding, Some(Binding::Definition(id)) if self.graph.is_textwrap_dedent(id))
            && call.arguments().len() == 1
            && !calls::has_unpacking(call);
        let selector_wait = signature.method.is_some_and(|method| {
            let class = &self.classes.declarations.definitions[method.class];
            self.graph.modules[class.definition.module].is_bundled("selectors")
                && class.methods[method.index].name.as_str() == "select"
        });
        let inference = self.inference;
        let can_stop = direct && scope.is_none() && !self.nonreturning_functions.is_empty();
        let qualified;
        let parameters = if !direct
            && skip == 1
            && receiver.is_none()
            && calls::unpacked_keywords(call)
            && let Some(class) = self.mapped_class(call, binding)
            && self.classes.methods[class]["__init__"].id == signature.id
        {
            // A static constructor has the same implicit receiver and
            // duplicate-argument diagnostics as a saved class value.
            qualified = self.record_class_object(class);
            calls::CallParameters::Constructor(signature, class, &qualified)
        } else if !direct
            && receiver.is_some()
            && skip == 1
            && calls::unpacked_keywords(call)
            && let Some(method) = signature.method
            && let class = &self.classes.declarations.definitions[method.class]
            && class.initializer == Some(method.index)
            && calls::named_mapping(call, &signature.params).is_some()
        {
            calls::CallParameters::BoundInitializer(signature, class.method_origins[method.index])
        } else {
            calls::CallParameters::Source { signature, skip }
        };
        let mut waiting = None;
        let bound = self.bind_eager_arguments(
            call,
            parameters,
            receiver,
            scope,
            can_stop.then_some(signature.returns),
            &mut |checker, index, argument| {
                let index = index + skip;
                let parameter = &signature.params[index];
                let declaration = signature.parameter_declaration(index);
                let direct_value =
                    |checker: &Checker<'_>, value: Expr, expected, site: ast::Expr<'_>| {
                        if can_stop && checker.terminating_operand(&value) {
                            Ok(value)
                        } else {
                            // An inferred parameter may need wider storage because the
                            // callee writes through it. The caller still owns the list.
                            if let Some(&ParameterOrigin::ListWrite { prior, item }) = signature.parameter_declarations.get(index)
                                && value.ty == prior
                                && let Some(declaration) = checker.value_declaration(&value)
                                && let Some(element) = checker.types.element(prior)
                            {
                                checker.expect(element, item, &site)
                                    .map_err(|error| error.expected_from(Some(declaration), site.range()))?;
                            }
                            match checker.direct_value(value, site, expected, parameter.sign_only) {
                                Err(failure) if failure.is_storage_mismatch(&site)
                                    && signature.inferred_formal(index) => {
                                    // Discard assumptions from a scalar default or earlier call.
                                    // A container producer may still settle on a common native layout.
                                    if let Some(inference) = inference
                                        && expected.builtin_scalar_name().is_some()
                                        && inference.parameter(signature.id, index) == Some(expected)
                                    {
                                        inference.argument_conflicts.borrow_mut().insert(
                                            (signature.id, index), (checker.module, failure)
                                        );
                                        inference.widen_parameter(signature.id, index, Type::Unrepresented);
                                    }
                                    Err(checker.unsupported_builtin("inferred argument storage", &site))
                                }
                                result => result,
                            }
                        }
                    };
                let timeout = selector_wait && parameter.name == "timeout";
                if dedent || timeout || (stat_mode && parameter.ty == Type::Int) {
                    let node = argument.site();
                    let value = argument.value(checker)?;
                    if can_stop && checker.terminating_operand(&value) {
                        return Ok(value);
                    }
                    if dedent {
                        return checker.dedent_text(value, node);
                    }
                    if timeout {
                        let seconds = checker.selector_seconds(value);
                        return checker.coerce(seconds, parameter.ty, &node);
                    }
                    if value.ty == Type::Bool {
                        return Ok(Expr {
                            ty: Type::Int,
                            kind: ExprKind::Builtin(Builtin::Int(None), vec![value]),
                        });
                    }
                    return checker.direct_value(value, node, parameter.ty, parameter.sign_only);
                }
                let Some(inference) = inference else {
                    return argument.check_with(
                        checker,
                        parameter.ty,
                        parameter.sign_only,
                        declaration,
                        direct_value,
                    );
                };
                let node = argument.site();
                let layout = inference.parameter(signature.id, index);
                // A generic class formal has no constructor context at its
                // first call. Use the same checked factory as explicit type[C].
                let argument = if matches!(layout, None | Some(Type::None))
                    && matches!(argument, calls::Supplied::Source(_))
                    && inference.generics.borrow().get(&signature.id).is_some_and(|contract| contract.class_input(index))
                    && let Some(class) = checker.class_reference(node)
                {
                    let ty = record_constructor_type(
                        class, node, checker.graph, checker.source, checker.classes.declarations, checker.types, 0,
                    )?;
                    calls::Supplied::Field(checker.record_constructor_value(class, class, ty, node)?, node)
                } else {
                    argument
                };
                let value = if let Some(ty) = layout {
                    if inference.none_default(signature.id, index) {
                        let value = argument.value(checker)?;
                        let expected = inference.widen_none_default(
                            signature.id,
                            index,
                            value.ty,
                            checker.types,
                        );
                        return checker.coerce(value, expected, &node);
                    }
                    let types = checker.types;
                    let inferred = inference.pending.borrow()[signature.id].inferred_params[index];
                    // Absence and a present value share the same optional ABI in either call order.
                    let scalar_join = |prior, actual| {
                        // Widen only after observing two distinct numeric inputs.
                        // Keep explicit annotations and single-type signatures intact.
                        if (inferred
                            || matches!(
                                signature.parameter_declarations.get(index),
                                Some(ParameterOrigin::Inferred)
                            ))
                            && matches!(prior, Type::Int | Type::Float)
                            && prior != actual
                            && (matches!(actual, Type::Int | Type::Float)
                                || actual == types.int_or_float())
                        {
                            return Some(types.int_or_float());
                        }
                        if inferred && prior != actual && types.path_input(prior) && types.path_input(actual) {
                            return types.join(prior, actual).filter(|&layout| layout != prior);
                        }
                        if inferred
                            && (prior == Type::None || actual == Type::None)
                            && prior != Type::Unrepresented
                            && actual != Type::Unrepresented
                        {
                            types.join(prior, actual).filter(|&layout| layout != prior)
                        } else {
                            None
                        }
                    };
                    // Normalized inline keywords carry the value range; source names have their own.
                    if closed_calls::keyword_field(node)
                        || call.arguments().keywords().iter().any(|kw| {
                            kw.arg().as_ref().is_some_and(|name| {
                                name.range() == node.range() && kw.value().range() == node.range()
                            })
                        })
                    {
                        let supplied = argument.value(checker)?;
                        let ty = inference.document_parameter(
                            signature,
                            checker.classes,
                            checker.types,
                            index,
                            ty,
                            supplied.ty,
                        );
                        let ty = checker.constrain_list_argument(
                            inference,
                            signature.id,
                            index,
                            node,
                            supplied.ty,
                            ty,
                        );
                        if checker.conflicting_list_argument(inference, node, supplied.ty, ty) {
                            return Err(checker.classified_error(
                                Kind::UnsupportedRepresentation, &node, "the inferred list return requires distinct consumer storage",
                            ));
                        }
                        let optional = scalar_join(ty, supplied.ty).or_else(|| {
                            (supplied.ty == Type::None
                                && ty != Type::None
                                && types.payload(ty).is_none())
                            .then(|| types.optional(ty))
                        });
                        if let Some(expected) = optional {
                            inference.widen_parameter(signature.id, index, expected);
                            return checker.coerce(supplied, expected, &node);
                        }
                        if checker.types.payload(supplied.ty) == Some(ty) {
                            inference.widen_parameter(signature.id, index, supplied.ty);
                            return Ok(supplied);
                        }
                        return direct_value(checker, supplied, ty, node);
                    }
                    // Revisit finite path inputs even after the second
                    // spelling established a union. Each newly observed
                    // alternative invalidates the inferred result.
                    if inferred
                        && (ty == Type::None || types.path_input(ty)
                            || types.element(ty) == Some(Type::Str))
                    {
                        let lines = types.list(Type::Str);
                        let wider = |other| {
                            if ty == other {
                                return None;
                            }
                            if let Some(layout) = scalar_join(ty, other) {
                                return Some(layout);
                            }
                            if other == types.list(Type::ObjectValue) && types.element(ty).is_some()
                            {
                                return Some(other);
                            }
                            if types
                                .payload(other)
                                .is_some_and(|payload| ty == Type::None || ty == payload)
                            {
                                return Some(other);
                            }
                            types.union(&[ty, other]).filter(|&union| {
                                types.members(union).is_some_and(|members| {
                                    members == [Type::Str, Type::Bytes]
                                        || members == [Type::Str, lines]
                                })
                            })
                        };
                        let value = match argument {
                            calls::Supplied::Source(node) => {
                                checker.expr_in_context(node, ty, |_, actual| {
                                    wider(actual).is_some()
                                }, direct_value, declaration)?
                            }
                            calls::Supplied::Field(value, _) => value,
                        };
                        let expected = if let Some(union) = wider(value.ty) {
                            inference.widen_parameter(signature.id, index, union);
                            union
                        } else {
                            ty
                        };
                        return direct_value(checker, value, expected, node);
                    }
                    if matches!(ty, Type::Class(class) if checker.classes.parsers.namespace(class))
                    {
                        let value = argument.value(checker)?;
                        let expected = if value.ty == ty {
                            ty
                        } else if let Some(parent) =
                            checker.classes.parsers.common_namespace(ty, value.ty)
                        {
                            if parent != ty {
                                inference.widen_namespace(
                                    signature.id,
                                    index,
                                    parent,
                                    &checker.classes.parsers,
                                );
                            }
                            parent
                        } else {
                            ty
                        };
                        checker.coerce(value, expected, &node)?
                    } else {
                        let ty =
                            inference.sequence_context(signature.id, index, ty, argument.site());
                        argument.check_with(
                            checker,
                            ty,
                            parameter.sign_only,
                            declaration,
                            |checker, value, expected, site| {
                                if let Some(member) = inference.sequence_member(
                                    signature.id,
                                    index,
                                    value.ty,
                                    checker,
                                ) {
                                    return inference.bind_sequence(
                                        signature.id,
                                        index,
                                        member,
                                        checker,
                                        value,
                                        site,
                                    );
                                }
                                if value.ty == Type::BuiltinClass
                                    && checker.types.unary_object_callback(expected)
                                    && parameter.default.is_none()
                                    && signature.method.is_some_and(|method| {
                                        checker.classes.declarations.definitions[method.class]
                                            .initializer == Some(method.index)
                                    })
                                {
                                    // Preserve the class handle. The final pass rechecks every
                                    // caller, so a real function cannot enter this class slot.
                                    if inference.parameter(signature.id, index) != Some(Type::BuiltinClass) {
                                        inference.widen_parameter(signature.id, index, Type::BuiltinClass);
                                    }
                                    return Ok(value);
                                }
                                if checker.types.payload(expected).unwrap_or(expected) == Type::NativeModule
                                    && checker.types.payload(value.ty).unwrap_or(value.ty) == Type::SourceModule
                                    && signature.method.is_none()
                                    && parameter.default.as_ref().is_none_or(|d| matches!(d.kind, ExprKind::None | ExprKind::Absent(_)))
                                    && !inference.generics.borrow().contains_key(&signature.id)
                                {
                                    let layout = source_inputs::layout(checker.types, expected);
                                    if inference.parameter(signature.id, index) != Some(layout) {
                                        inference.widen_parameter(signature.id, index, layout);
                                    }
                                    return checker.coerce(value, layout, &site);
                                }
                                if let Some(layout) = inference.forward_stream_input(
                                    signature, index, expected, value.ty, checker,
                                ) {
                                    return checker.coerce(value, layout, &site);
                                }
                                if checker.types.is_io_union(value.ty)
                                    && matches!(expected, Type::TextIO | Type::BinaryIO)
                                    && signature.method.is_none()
                                    && parameter.default.is_none()
                                    && !inference.generics.borrow().contains_key(&signature.id)
                                {
                                    if inference.parameter(signature.id, index) != Some(value.ty) {
                                        inference.widen_parameter(signature.id, index, value.ty);
                                    }
                                    return Ok(value);
                                }
                                let expected = inference.document_parameter(
                                    signature,
                                    checker.classes,
                                    checker.types,
                                    index,
                                    expected,
                                    value.ty,
                                );
                                let expected = checker.constrain_list_argument(
                                    inference,
                                    signature.id,
                                    index,
                                    site,
                                    value.ty,
                                    expected,
                                );
                                if checker.conflicting_list_argument(inference, site, value.ty, expected) {
                                    return Err(checker.classified_error(
                                        Kind::UnsupportedRepresentation, &site, "the inferred list return requires distinct consumer storage",
                                    ));
                                }
                                if let Some(layout) = scalar_join(expected, value.ty) {
                                    inference.widen_parameter(signature.id, index, layout);
                                    return direct_value(checker, value, layout, site);
                                }
                                // A recursive visitor may receive both a
                                // record and one of its optional links.
                                if inferred && let Type::Class(owner) = expected
                                    && types.payload(value.ty) == Some(expected)
                                    && checker.classes.fields[owner].contains(&value.ty)
                                {
                                    inference.widen_parameter(signature.id, index, value.ty);
                                    return Ok(value);
                                }
                                // The bound operand supplies storage evidence for this parameter.
                                if value.ty == Type::Unrepresented
                                    && expected != Type::Unrepresented
                                    && inference.pending.borrow()[signature.id].inferred_params
                                        [index]
                                {
                                    inference.widen_parameter(
                                        signature.id,
                                        index,
                                        Type::Unrepresented,
                                    );
                                    Ok(value)
                                } else {
                                    direct_value(checker, value, expected, site)
                                }
                            },
                        )?
                    }
                } else {
                    let value = match argument.value(checker) {
                        Err(error @ Failure::Pending {
                            dependency: Dependency::Signature { id, missing_callable_parameters: true }, ..
                        }) if direct && waiting.is_none()
                            && inference.can_defer(checker, call, signature, node, id) =>
                        {
                            // This discovery-only argument list is discarded below.
                            waiting = Some((index, id, error));
                            return Ok(Expr::unrepresented());
                        }
                        other => other?,
                    };
                    checker.keep_module_list_layout(&value);
                    if !can_stop || !checker.terminating_operand(&value) {
                        if checker.defaulted_list(&value) {
                            inference.empty_list_arguments.borrow_mut().insert((signature.id, index));
                        } else {
                            inference.learn_parameter(signature.id, index, value.ty);
                        }
                    }
                    value
                };
                Ok(value)
            },
        );
        if let Some((index, target, error)) = waiting {
            if matches!(
                bound,
                Ok(ControlFlow::Continue(_)) | Err(Failure::Pending { .. })
            ) && let Some(inference) = inference
            {
                inference.forwarded_inputs(self, binding, signature, index, target);
            }
            return Err(error);
        }
        bound
    }

    pub(super) fn defaulted_list(&self, value: &Expr) -> bool {
        value.ty == Type::ListInt
            && match &value.kind {
                ExprKind::List(items) => items.is_empty(),
                ExprKind::Local(slot) => self.defaulted_lists.contains(slot),
                _ => false,
            }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn guarded_sequence_annotations_use_the_same_layouts_as_eager_imports() {
        let dir = tempfile::tempdir().unwrap();
        let entry = dir.path().join("main.py");
        let guarded = include_str!("../../../../tests/fixtures/iterables/guarded_rows.py")
            .replace("\r\n", "\n");
        let eager = guarded.replace("if TYPE_CHECKING:\n    from", "from");
        assert_ne!(guarded, eager);
        for source in [&guarded, &eager] {
            std::fs::write(&entry, source).unwrap();
            for plain_native in [false, true] {
                let options = crate::CompileOptions {
                    plain_native,
                    ..Default::default()
                };
                crate::check_file_with_options(&entry, None, &options).unwrap();
            }
        }
    }

    #[test]
    fn annotated_callers_also_supply_sequence_layouts() {
        let dir = tempfile::tempdir().unwrap();
        let entry = dir.path().join("main.py");
        for annotated in ["", " -> None"] {
            let source = format!(
                "from collections.abc import Sequence\ndef emit(rows: Sequence[str]) -> None:\n    for row in rows:\n        print(row)\ndef relay(items: tuple[str, ...]){annotated}:\n    emit(items)\nrelay(('a', 'b'))\nemit(['c'])\n"
            );
            std::fs::write(&entry, source).unwrap();
            for plain_native in [false, true] {
                let options = crate::CompileOptions {
                    plain_native,
                    ..Default::default()
                };
                crate::check_file_with_options(&entry, None, &options).unwrap();
            }
        }
    }

    #[test]
    fn imported_field_chains_do_not_require_recursive_member_lookup() {
        use std::fmt::Write;
        let dir = tempfile::tempdir().unwrap();
        let mut source = "class C:\n    def __init__(self, x):\n        self.f0 = x\n".to_owned();
        for i in 1..=128 {
            writeln!(source, "        self.f{i} = self.f{} + 1", i - 1).unwrap();
        }
        std::fs::write(dir.path().join("model.py"), source).unwrap();
        let entry = dir.path().join("main.py");
        std::fs::write(&entry, "from model import C\nprint(C(1).f128)\n").unwrap();
        for reachable_only in [false, true] {
            let options = crate::CompileOptions {
                reachable_only,
                ..Default::default()
            };
            crate::check_file_with_options(&entry, None, &options).unwrap();
        }
    }

    #[test]
    fn inferred_fields_preserve_exact_types_and_inherited_offsets() {
        let source = include_str!("../../../../tests/fixtures/classes/inferred_fields.py");
        let mut graph = SourceGraph::single(source).unwrap();
        let fixed = crate::checked_lower(&mut graph).unwrap();
        let module = &fixed.ir.0;
        let id = |name: &str| {
            module
                .class_metadata
                .iter()
                .position(|class| class.name == name)
                .unwrap()
        };
        let record = id("Record");
        let names = module.types.list(Type::Str);
        let layout = [Type::Str, Type::Int, Type::Int, names];
        assert_eq!(module.class_fields[record], layout);
        assert_eq!(module.class_fields[id("Special")], layout);
        assert_eq!(module.class_fields[id("Holder")], [Type::Class(record)]);
        let nullable = module.types.optional(Type::Str);
        assert_eq!(
            module.class_fields[id("Label")],
            [nullable, module.types.list(nullable)]
        );
    }

    #[test]
    fn inferred_fields_learn_from_subclass_only_calls() {
        crate::check(
            "class Base:\n    def __init__(self, count): self.count = count\nclass Child(Base): pass\nprint(Child(count=4).count + 1)\n",
        )
        .unwrap();
    }

    #[test]
    fn inferred_fields_share_inherited_none_default_evidence() {
        let base =
            "class Base:\n    def __init__(self, x=None): self.x = x\nclass Child(Base): pass\n";
        for usage in ["Base()\nChild('x')", "Base('x')\nChild()", "Child(x='x')"] {
            crate::check(&format!("{base}{usage}\n")).unwrap();
        }
        let independent = base.replace("self.x = x", "self.x = 1");
        crate::check(&format!("{independent}Base(1)\nChild('x')\n")).unwrap();
        for usage in ["Base(1)\nChild('x')", "Child('x')\nBase(1)"] {
            assert!(crate::check(&format!("{base}{usage}\n")).is_err());
        }
    }

    #[test]
    fn inferred_fields_require_consistent_constructor_and_store_types() {
        let cell = "class Cell:\n    def __init__(self, value): self.value = value\n";
        for (usage, location, detail) in [
            (
                "",
                "2:32",
                "cannot infer a fixed native type for 'Cell.value'",
            ),
            (
                "Cell(1)\nCell(value='wrong')\n",
                "4:12",
                "one native type across calls (expected int, got str)",
            ),
            (
                "obj = Cell(1)\nobj.value = 'wrong'\n",
                "4:13",
                "expected int, got str",
            ),
        ] {
            let message = crate::check(&format!("{cell}{usage}")).unwrap_err();
            assert!(
                message.contains(location) && message.contains(detail),
                "{message}"
            );
        }
        for usage in [
            "class Child(Cell): pass\nCell(1)\nChild('wrong')\n",
            "obj = Cell([1])\nobj.value.append('wrong')\n",
        ] {
            let source = format!("{cell}{usage}");
            assert!(crate::check(&source).is_err(), "{source}");
        }
    }

    #[test]
    fn inferred_fields_recheck_cycles_through_container_layouts() {
        let source = "class Node:\n    def __init__(self): self.children = children()\ndef children() -> list[Node]: return []\nNode()\n";
        let message = crate::check(source).unwrap_err();
        assert!(message.contains("cyclic heap types"), "{message}");
    }

    #[test]
    fn fresh_list_joins_direct_conditional_and_loop_constructors() {
        let source = r#"class Base: pass
class Left(Base): pass
class Right(Base): pass
def run(flag: bool, items: list[int]) -> None:
    values = []
    if flag: values.append(Left())
    if flag: values.append(Right())
    if flag: values.append(Left())
    if flag: values.append(Right())
    if flag: values.append(Left())
    if flag: values.append(Right())
    for item in items: values.append(Left())
    for item in items: values.append(Right())
    for item in items: values.append(Left())
    for item in items: values.append(Right())
    for item in items: values.append(Left())
    for item in items: values.append(Right())
    if not values: values = [Left()]
run(True, [1])
"#;
        crate::check(source).unwrap();
    }

    #[test]
    fn fresh_list_cannot_join_past_another_reference() {
        let classes = "class Base: pass\nclass Left(Base): pass\nclass Right(Base): pass\n";
        for boundary in [
            "    alias = values\n",
            "    alias = values\n    alias.append(Right())\n",
            "    values = []\n",
            "    if not values: pass\n",
            "    print(0)\n",
        ] {
            let source = format!(
                "{classes}def consume(groups: list[list[Left]]) -> None: pass\ndef run(flag: bool) -> None:\n    values = []\n    values.append(Left())\n{boundary}    values.append(Right())\nrun(True)\n"
            );
            let mut graph = SourceGraph::single(&source).unwrap();
            assert!(crate::checked_lower(&mut graph).is_err());
            assert!(crate::check(&source).is_err());
        }
        // Distinct allocations at the join have no single proven origin.
        let ambiguous = format!(
            "{classes}def run(flag: bool) -> None:\n    values = []\n    values.append(Left())\n    if flag: values = []\n    values.append(Right())\nrun(True)\n"
        );
        assert!(crate::check(&ambiguous).is_err());
        let typed = format!(
            "{classes}def consume(groups: list[list[Left]]) -> None: pass\ndef run() -> None:\n    values = []\n    values.append(Left())\n    consume([values])\n    values.append(Right())\nrun()\n"
        );
        assert!(crate::check(&typed).is_err());
        let monomorphic = format!(
            "{classes}def run() -> None:\n    values = []\n    print(0)\n    values.append(Left())\n    values.append(Left())\nrun()\n"
        );
        crate::check(&monomorphic).unwrap();
    }

    #[test]
    fn nonconstructor_insertions_require_a_common_class_annotation() {
        let classes = "class Base: pass\nclass Left(Base): pass\nclass Right(Base): pass\nclass Other: pass\ndef make() -> Right: return Right()\n";
        for value in ["Right()", "make()", "Other()"] {
            let source = format!(
                "{classes}def run() -> None:\n    values: list[Left] = []\n    values.append(Left())\n    values.append({value})\nrun()\n"
            );
            assert!(crate::check(&source).is_err());
            let inferred = crate::check(&source.replace(": list[Left]", ""));
            if value == "Right()" {
                inferred.unwrap();
            } else {
                assert!(inferred.unwrap_err().contains("fixed type"));
            }
        }
        crate::check(&format!(
            "{classes}def run() -> None:\n    values: list[Base] = []\n    values.append(Left())\n    values.append(Right())\n    values.append(make())\nrun()\n"
        )).unwrap();
        crate::check(
            "def run() -> None:\n    values = []\n    alias = values\n    values.append(1)\n    seen = set()\n    seen.add(1)\nrun()\n",
        )
        .unwrap();
    }

    #[test]
    fn a_provisional_method_result_preserves_the_first_argument_supplier() {
        let directory = tempfile::tempdir().unwrap();
        let file = directory.path().join("main.py");
        for initializer in ["list(map(Item().read, [0]))[0]", "copy.copy(Item())"] {
            let source = format!(
                r#"import copy

class Item:
    def __copy__(self): return self
    def read(self, n=0): return self
    def __getitem__(self, key) -> bool: return True

SOURCE = {initializer}
VALUE = SOURCE

def first():
    def get(): return [VALUE]
    values = get()
    (values[0] or [False])[0]
    values += values

def rival(item: Item): return item[later()]
def later(): return "key"

first()
rival(Item())
"#
            );
            std::fs::write(&file, source).unwrap();
            let error = crate::check_file(&file, None).unwrap_err();
            assert!(
                error.contains(":17:31: Imre: expected int, got str"),
                "{error}"
            );
        }
    }

    #[test]
    fn a_saved_method_uses_its_later_inferred_return() {
        let directory = tempfile::tempdir().unwrap();
        let file = directory.path().join("main.py");
        let source = r"from typing import Callable
import logging
class Reader:
    def read(self, n=0): return later()
class Saver:
    def save(self, r: Reader):
        saved = r.read
        accept(saved)
def accept(fn: Callable[[int], None]) -> None: pass
def later(): return payload()
def payload(): return 9
Saver().save(Reader())
print(Reader().read())
";
        std::fs::write(&file, source).unwrap();
        let error = crate::check_file(&file, None).unwrap_err();
        assert!(
            error.contains("8:16: Imre: expected Callable[[int], None], got Callable[[int], int]"),
            "{error}"
        );
    }

    #[test]
    fn a_polymorphic_receiver_is_rejected_and_a_fixed_receiver_checks_its_argument() {
        let directory = tempfile::tempdir().unwrap();
        let file = directory.path().join("main.py");
        let source = concat!(
            "def invoke(receiver, n: int): return receiver.render(n)\n",
            "class Reader:\n    def render(self, n: int) -> int: return n\n",
            "try: invoke(0, 1)\nexcept AttributeError: pass\n",
            "print(invoke(Reader(), 2))\n",
        );
        std::fs::write(&file, source).unwrap();
        let error = crate::check_file(&file, None).unwrap_err();
        assert!(
            error.contains("parameter 'receiver' of 'invoke'"),
            "{error}"
        );
        let source = source.replace("try: invoke(0, 1)\nexcept AttributeError: pass\n", "");
        std::fs::write(&file, &source).unwrap();
        crate::check_file(&file, None).unwrap();
        std::fs::write(&file, source.replace("Reader(), 2", "Reader(), 'bad'")).unwrap();
        let error = crate::check_file(&file, None).unwrap_err();
        assert!(error.contains("expected int, got str"), "{error}");
    }

    #[test]
    fn a_module_list_default_requires_a_stable_binding_and_exact_layout() {
        let good = "def make(): return [1, 2]
values = make()
def read(data=values): return data[0]
print(read())
";
        let mut graph = SourceGraph::single(good).unwrap();
        crate::checked_lower(&mut graph).unwrap();
        for bad in [
            good.replace("print(read())", "values = [3]\nprint(read())"),
            good.replace("print(read())", "print(read(['different']))"),
            good.replace("return [1, 2]", "return 'text'"),
            good.replace(
                "print(read())",
                "def reset():\n    global values\n    values = [3]\nreset()\nprint(read())",
            ),
        ] {
            let Ok(mut graph) = SourceGraph::single(&bad) else {
                continue;
            };
            assert!(crate::checked_lower(&mut graph).is_err(), "{bad}");
        }
    }

    #[test]
    fn method_defaults_reuse_only_a_single_exact_module_binding() {
        let good = "values = [1, 2]
class C:
    def read(self, data: list[int] = values) -> int: return data[0]
print(C().read())
";
        let mut graph = SourceGraph::single(good).unwrap();
        crate::checked_lower(&mut graph).unwrap();
        for bad in [
            good.replace("[1, 2]", "['one']"),
            good.replace("print(C()", "values = [3]\nprint(C()"),
            good.replace("class C:", "class C:\n    values = [3]"),
            good.replace(
                "print(C()",
                "def reset():\n    global values\n    values = [3]\nreset()\nprint(C()",
            ),
        ] {
            if let Ok(mut graph) = SourceGraph::single(&bad) {
                assert!(crate::checked_lower(&mut graph).is_err(), "{bad}");
            }
        }
    }

    #[test]
    fn initializer_revisits_argument_after_return_discovery() {
        crate::check(
            r#"def keep(x, y=None):
    print(y)
    return x

print(keep(1), keep(2, "also"))

def mark():
    return 1

print(mark())
"#,
        )
        .unwrap();
    }

    #[test]
    fn a_none_default_accepts_a_guarded_record() {
        let mut graph = SourceGraph::single(concat!(
            "class Parcel:\n    def __init__(self, n: int): self.n = n\n",
            "class Scale:\n    def weight(self, value=None) -> int:\n",
            "        if value is not None: return value.n\n        return -1\n",
            "scale = Scale()\nprint(scale.weight(), scale.weight(Parcel(7)), scale.weight(value=None))\n",
        ))
        .unwrap();
        crate::checked_lower(&mut graph).unwrap();
    }

    #[test]
    fn an_inferred_set_uses_string_storage_and_native_insertion() {
        let text = concat!(
            "def gather(text):\n",
            "    values = set()\n",
            "    for char in text:\n",
            "        values.add(char)\n",
            "    return sorted(values)\n",
            "print(gather('aba'))\n",
        );
        let mut graph = SourceGraph::single(text).unwrap();
        let fixed = crate::checked_lower(&mut graph).unwrap();
        let mut constructor = false;
        let mut insertion = false;
        ir::walk_expressions(
            &fixed.ir.0.functions[0].body,
            &mut |value| match value.kind {
                ExprKind::Set {
                    element: Type::Str, ..
                } => constructor = true,
                ExprKind::Builtin(Builtin::SetAdd, _) => insertion = true,
                _ => {}
            },
        );
        assert!(constructor && insertion);
    }

    #[test]
    fn an_imported_native_leaf_keeps_its_settled_return() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/fixtures/inference/imported");
        let mut graph = SourceGraph::load(&root.join("main.py"), Some(&root), &[]).unwrap();
        crate::checked_lower(&mut graph).unwrap();
    }

    #[test]
    fn an_independent_opaque_result_does_not_hide_a_checked_operand() {
        let mut graph = SourceGraph::single(concat!(
            "def rejected(arg: int):\n",
            "    values: list[int] = [1]\n",
            "    values.append(True)\n",
            "    return arg\n",
            "def distinct():\n",
            "    return set()\n",
        ))
        .unwrap();
        let diagnostic = super::super::lower_with_caller_cache(&mut graph, None)
            .err()
            .unwrap();
        assert_eq!(diagnostic.kind, Kind::ExactType);
        assert!(diagnostic.to_string().contains(":3:19:"), "{diagnostic}");
    }
    #[test]
    fn inferred_arguments_do_not_hide_an_invalid_operation_in_another_body() {
        let directory = tempfile::tempdir().unwrap();
        let file = directory.path().join("main.py");
        let source = concat!(
            "import os\n\n",
            "def first():\n    blocked()\n    choose(later_int())\n\n",
            "def rival():\n    choose(later_str())\n\n",
            "def choose(value) -> None:\n    print(value)\n\n",
            "def later_int():\n    return 7\n\n",
            "def later_str():\n    return \"later\"\n\n",
            "def blocked():\n    os.path.abspath(1)\n\n",
            "first()\nrival()\n",
        );
        std::fs::write(&file, source).unwrap();
        let error = crate::check_file(&file, None).unwrap_err();
        assert!(
            error.contains(":20:21: Imre: expected str, bytes or pathlib.Path"),
            "{error}"
        );
    }

    #[test]
    fn a_discarded_pending_call_does_not_hide_a_checked_operand() {
        let mut graph = SourceGraph::single(concat!(
            "def cycle(): return cycle()\n",
            "def rejected():\n",
            "    cycle()\n",
            "    values: list[int] = [1]\n",
            "    values.append(True)\n",
        ))
        .unwrap();
        let error = super::super::lower_with_caller_cache(&mut graph, None)
            .err()
            .unwrap();
        assert_eq!(error.kind, Kind::ExactType);
        assert!(error.to_string().contains(":5:19:"));
    }

    #[test]
    fn a_return_replaced_by_finally_does_not_supply_a_forwarded_argument() {
        let directory = tempfile::tempdir().unwrap();
        let file = directory.path().join("main.py");
        let source = concat!(
            "def choose():\n",
            "    try: return 'wrong'\n",
            "    finally: raise SystemExit(13)\n",
            "def take(value: int) -> int: return value\n",
            "def relay(arg: int): return take(arg)\n",
            "print(relay(choose()))\n",
        );
        std::fs::write(&file, source).unwrap();
        crate::check_file(&file, None).unwrap();
        let typed = source.replace(
            "print(relay(choose()))",
            "def caller() -> int: return take(choose())\nprint(caller())",
        );
        std::fs::write(&file, typed).unwrap();
        crate::check_file(&file, None).unwrap();
        let mixed = source.replace(
            "def relay(arg: int): return take(arg)\nprint(relay(choose()))",
            "def select(flag: bool):\n    if flag: return choose()\n    return 7\nprint(select(False))",
        );
        std::fs::write(&file, &mixed).unwrap();
        crate::check_file(&file, None).unwrap();
        std::fs::write(&file, mixed.replace("raise SystemExit(13)", "pass")).unwrap();
        let error = crate::check_file(&file, None).unwrap_err();
        assert!(
            error.contains("incompatible return types in `select`"),
            "{error}"
        );
        let stored = source.replace(
            "def relay(arg: int): return take(arg)\nprint(relay(choose()))",
            "value: int = take(choose())\nprint(value)",
        );
        let reannotated = stored.replace(
            "value: int = take(choose())\nprint(value)",
            "def outer() -> int:\n    value: str = 'old'\n    value: int = take(choose())\n    return value\nprint(outer())",
        );
        let item = stored.replace(
            "value: int = take(choose())\nprint(value)",
            "def key() -> int: return 0\nvalues = [0]\nvalues[key()] = take(choose())\nprint(values[0])",
        );
        let fresh = stored.replace("value: int =", "value =");
        for program in [&stored, &reannotated, &item, &fresh] {
            std::fs::write(&file, program).unwrap();
            let mut graph = crate::modules::SourceGraph::load(&file, None, &[]).unwrap();
            crate::checked_lower(&mut graph).unwrap();
        }
        std::fs::write(&file, item.replace("raise SystemExit(13)", "pass")).unwrap();
        let error = crate::check_file(&file, None).unwrap_err();
        assert!(
            error.contains(":7:22: Imre: expected int, got str"),
            "{error}"
        );
        std::fs::write(&file, stored.replace("raise SystemExit(13)", "pass")).unwrap();
        let error = crate::check_file(&file, None).unwrap_err();
        assert!(
            error.contains(":5:19: Imre: expected int, got str"),
            "{error}"
        );
        std::fs::write(&file, source.replace("raise SystemExit(13)", "pass")).unwrap();
        let error = crate::check_file(&file, None).unwrap_err();
        assert!(error.contains("expected int, got str"), "{error}");
    }

    #[test]
    fn a_terminating_argument_supplies_neither_its_value_nor_a_later_argument() {
        let directory = tempfile::tempdir().unwrap();
        let file = directory.path().join("main.py");
        let source = concat!(
            "def first():\n",
            "    print('first')\n",
            "    raise SystemExit(13)\n",
            "def text(): return 'wrong'\n",
            "def pair(x: int, y: int): return y\n",
            "print(pair(first(), text()))\n",
        );
        std::fs::write(&file, source).unwrap();
        crate::check_file(&file, None).unwrap();
        for (returned, diagnostic) in [
            ("None", ":6:12: Imre: expected int, got None"),
            ("37", ":6:21: Imre: expected int, got str"),
        ] {
            std::fs::write(
                &file,
                source.replace("raise SystemExit(13)", &format!("return {returned}")),
            )
            .unwrap();
            let error = crate::check_file(&file, None).unwrap_err();
            assert!(error.contains(diagnostic), "{error}");
        }
    }

    #[test]
    fn inferred_returns_require_a_single_type() {
        let directory = tempfile::tempdir().unwrap();
        let file = directory.path().join("main.py");
        std::fs::write(
            &file,
            concat!(
                "def choose(mode: int):\n",
                "    if mode == 1: return 5\n",
                "    if mode == 2: return 'known'\n",
                "    return set()\n",
                "print(choose(1), choose(2), choose(3))\n",
            ),
        )
        .unwrap();
        let error = crate::check_file(&file, None).unwrap_err();
        assert!(error.contains("fixed return type for 'choose'"), "{error}");

        std::fs::write(
            &file,
            concat!(
                "def label():\n",
                "    pass\n",
                "    return 'known'\n",
                "def take(n: int): return n\n",
                "print(take(label()))\n",
            ),
        )
        .unwrap();
        let error = crate::check_file(&file, None).unwrap_err();
        assert!(
            error.contains("main.py:5:12: Imre: expected int, got str"),
            "{error}"
        );
    }

    #[test]
    fn a_typed_callback_reports_the_inferred_return_at_the_argument() {
        let directory = tempfile::tempdir().unwrap();
        let file = directory.path().join("main.py");
        let source = concat!(
            "from typing import Callable\n",
            "import argparse\n",
            "def invoke(f: Callable[[list[str]], str]) -> str:\n    return f([])\n",
            "def exercise() -> None:\n    print(invoke(produce))\n",
            "def produce(x: list[str]) -> argparse.Namespace:\n",
            "    p = argparse.ArgumentParser()\n",
            "    p.add_argument('--size', default='4')\n",
            "    return p.parse_args(x)\n",
            "exercise()\n",
        );
        std::fs::write(&file, source).unwrap();
        let error = crate::check_file(&file, None).unwrap_err();
        assert!(
            error.contains("main.py:6:18: Imre: expected Callable[[list[str]], str], got Callable[[list[str]], main.Namespace]"),
            "{error}"
        );
    }

    #[test]
    fn unsupported_generator_reports_the_yield_site() {
        let directory = tempfile::tempdir().unwrap();
        let file = directory.path().join("main.py");
        let source = concat!(
            "def leaf(): return 42\n",
            "def sequence(x: int) -> object:\n",
            "    yield x\n",
            "print(next(sequence(leaf())))\n",
        );
        std::fs::write(&file, source).unwrap();
        let error = crate::check_file(&file, None).unwrap_err();
        assert!(
            error.contains("main.py:3:5: Imre: this yield cannot be compiled natively"),
            "{error}"
        );
    }
}
