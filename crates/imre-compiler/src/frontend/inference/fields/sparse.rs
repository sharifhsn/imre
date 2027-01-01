//! Type evidence for a sparse child table populated after construction.
//! None is still an actual stored value. A candidate never elides a
//! lookup, proves presence, or changes the order in which stores run.

use super::*;

#[derive(Default)]
struct Body<'a> {
    assignments: Vec<ast::StmtAssign<'a>>,
    loops: Vec<ast::StmtFor<'a>>,
    returns: Vec<ast::Expr<'a>>,
}

impl<'a> Visitor<'a> for Body<'a> {
    fn visit_stmt(&mut self, stmt: ast::Stmt<'a>) {
        match stmt.classify() {
            ast::StmtKind::ClassDef(_) | ast::StmtKind::FunctionDef(_) => return,
            ast::StmtKind::Assign(s) => self.assignments.push(s),
            ast::StmtKind::For(s) => self.loops.push(s),
            ast::StmtKind::Return(s) if let Some(value) = &s.value() => self.returns.push(*value),
            _ => {}
        }
        walk_stmt(self, stmt.classify());
    }
}

impl Checker<'_> {
    /// Only a linked allocation stored into an indexed attribute can
    /// establish the recursive element type. A None-filled table alone
    /// provides no evidence. Every candidate is rechecked by assignment
    /// lowering and by the complete ownership graph before emission.
    pub(super) fn sparse_context(
        &self,
        attr: ast::ExprAttribute<'_>,
        rhs: ast::Expr<'_>,
    ) -> Option<Type> {
        let id = self.class?;
        let class = &self.classes.declarations.definitions[id];
        if !class.bases.is_empty()
            || class.dataclass.is_some()
            || class.fixed_slots
            || !self.types.concrete_subclasses(id).is_empty()
            || class.generated_initializer
            || !class.callback_fields.is_empty()
        {
            return None;
        }
        let name = attr.attr().as_str();
        let index = class.fields.iter().position(|f| f.name == name)?;
        if self.classes.fields[id][index] != Type::Unrepresented
            || !self.field_defining_store(id, index, attr)
        {
            return None;
        }
        let init = &class.methods[class.initializer?];
        let receiver = init
            .node()
            .parameters()
            .iter_non_variadic()
            .next()?
            .name()
            .as_str();
        let mut candidates = HashSet::new();
        for s in init.node().body() {
            if let Some((target, value)) = crate::classes::initializer_slot(init.node(), s)
                && let Some(c) = value.as_list_comp_expr()
                && c.elt().is_none_literal_expr()
                && let Some(field) = crate::classes::receiver_field(target, receiver)
            {
                candidates.insert(field);
            }
        }
        if candidates.is_empty() {
            return None;
        }
        let mut fields = HashSet::new();
        let mut methods = Vec::new();
        for method in &class.methods {
            if method.name.as_str() == "__init__" || !method.node().decorator_list().is_empty() {
                continue;
            }
            let Some(first) = method.node().parameters().iter_non_variadic().next() else {
                continue;
            };
            let mut body = Body::default();
            body.visit_body(method.node().body());
            let mut records = HashSet::from([first.name().to_string()]);
            for assign in &body.assignments {
                let Some(call) = assign.value().as_call_expr() else {
                    continue;
                };
                if self.graph.resolve(self.module, call.func())
                    != Some(Binding::Definition(class.definition))
                {
                    continue;
                }
                for target in assign.targets() {
                    if let Some(var) = target.as_name_expr() {
                        records.insert(var.id().to_string());
                    }
                }
            }
            for assign in &body.assignments {
                let allocation = assign.value().as_call_expr().is_some_and(|call| {
                    self.graph.resolve(self.module, call.func())
                        == Some(Binding::Definition(class.definition))
                });
                let record = assign
                    .value()
                    .as_name_expr()
                    .is_some_and(|n| records.contains(n.id()));
                if !allocation && !record {
                    continue;
                }
                for target in assign.targets() {
                    if let Some(store) = target.as_subscript_expr()
                        && let Some(table) = store.value().as_attribute_expr()
                        && candidates.contains(table.attr().as_str())
                    {
                        fields.insert(table.attr().as_str());
                    }
                }
            }
            methods.push((method.name.as_str(), records, body));
        }
        if fields.is_empty() {
            return None;
        }
        let link = self.types.optional(Type::Class(id));
        if !rhs.is_none_literal_expr() {
            return fields.contains(name).then(|| self.types.list(link));
        }
        // Parent links can be written from another reference to the
        // receiver. A selected child can also be returned by a helper.
        let table = |e: ast::Expr<'_>| {
            e.as_attribute_expr()
                .is_some_and(|a| fields.contains(a.attr().as_str()))
        };
        let mut returning = HashSet::new();
        for (method, records, body) in &mut methods {
            for loop_ in &body.loops {
                if table(loop_.iter())
                    && let Some(n) = loop_.target().as_name_expr()
                {
                    records.insert(n.id().to_string());
                }
            }
            for assign in &body.assignments {
                if assign
                    .value()
                    .as_name_expr()
                    .is_some_and(|n| records.contains(n.id()))
                    || assign
                        .value()
                        .as_subscript_expr()
                        .is_some_and(|s| table(s.value()))
                {
                    for dest in assign.targets() {
                        if let Some(n) = dest.as_name_expr() {
                            records.insert(n.id().to_string());
                        }
                    }
                }
            }
            if body
                .returns
                .iter()
                .any(|e| e.as_name_expr().is_some_and(|n| records.contains(n.id())))
            {
                returning.insert(*method);
            }
        }
        for (_, records, body) in methods {
            for assign in body.assignments {
                if !assign.targets().iter().any(|target| {
                    target
                        .as_attribute_expr()
                        .is_some_and(|a| a.attr().as_str() == name)
                }) {
                    continue;
                }
                if assign
                    .value()
                    .as_name_expr()
                    .is_some_and(|n| records.contains(n.id()))
                    || assign
                        .value()
                        .as_call_expr()
                        .and_then(|c| c.func().as_attribute_expr())
                        .is_some_and(|a| returning.contains(a.attr().as_str()))
                {
                    return Some(link);
                }
            }
        }
        None
    }
}
