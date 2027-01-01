//! A syntax edge is immutable: the operations exposed on arena nodes never
//! replace child nodes. Remember a successful class check on a local path
//! until control flow loses the proof or the root is rebound. No field
//! values are cached and no runtime dictionaries are needed.
use super::*;
use imre_ast::python_ast::{AstType as Shape, Kind};

impl Checker<'_> {
    fn syntax_path(&self, last: ast::ExprAttribute<'_>) -> Option<(usize, Vec<String>)> {
        let mut field = last;
        let mut path = Vec::new();
        loop {
            path.push(field.attr().to_string());
            match field.value().classify() {
                ast::ExprKind::Name(name) => {
                    let slot = *self.names.get(name.id())?;
                    if !matches!(self.locals[slot], Type::PythonAst(_)) {
                        return None;
                    }
                    path.reverse();
                    return Some((slot, path));
                }
                ast::ExprKind::Attribute(parent) => field = parent,
                _ => return None,
            }
        }
    }

    pub(super) fn syntax_projection(&self, field: ast::ExprAttribute<'_>, value: Expr) -> Expr {
        if let Type::PythonAst(storage) = value.ty
            && let Some(paths) = self.narrowed.paths()
            && let Some(key) = self.syntax_path(field)
            && let Some(&ty @ Type::PythonAst(Shape::Node(kind))) = paths.get(&key)
            && match storage {
                Shape::Node(base) => kind.is_a(base),
                Shape::Field => true,
                Shape::Alternatives(_) => self.types.syntax_subtype(ty, value.ty),
            }
        {
            return python_ast::project(value, ty, self.types);
        }
        value
    }

    // A Python TypeGuard can legally return an arbitrary bool. Prove the
    // positive implication from the checked body before choosing a layout.
    fn syntax_predicate(&self, function: ast::Expr<'_>) -> Option<Kind> {
        let name = function.as_name_expr()?;
        if self.names.contains_key(name.id()) || self.local_function_binding(function).is_some() {
            return None;
        }
        let Binding::Definition(id) = self.resolve(function)? else {
            return None;
        };
        let ast::StmtKind::FunctionDef(f) = (self.graph.modules[id.module]
            .parsed
            .suite()
            .get(id.statement)?)
        .classify() else {
            return None;
        };
        let [formal] = imre_ast::positional_or_keyword(f.parameters()).as_array()?;
        if f.parameters().len() != 1
            || !f.decorator_list().is_empty()
            || f.is_async()
            || f.type_params().is_some()
        {
            return None;
        }
        let ast::ExprKind::Subscript(result) = (f.returns()?).classify() else {
            return None;
        };
        if self.graph.resolve_type(id.module, result.value())
            != Some(Binding::Intrinsic(Intrinsic::Declaration(
                "typing.TypeGuard",
            )))
        {
            return None;
        }
        let Binding::Intrinsic(Intrinsic::AstClass(kind)) =
            self.graph.resolve_type(id.module, result.slice())?
        else {
            return None;
        };
        let ret = match f.body() {
            items0
                if let Some([ast::StmtKind::Return(ret)]) = items0
                    .as_array()
                    .map(|nodes| nodes.map(|node| node.classify())) =>
            {
                ret
            }
            items0
                if let Some([ast::StmtKind::Expr(doc), ast::StmtKind::Return(ret)]) = items0
                    .as_array()
                    .map(|nodes| nodes.map(|node| node.classify()))
                    && doc.value().is_string_literal_expr() =>
            {
                ret
            }
            _ => return None,
        };
        let expr = ret.value()?;
        let first = match expr.classify() {
            ast::ExprKind::BoolOp(op) if op.op() == ast::BoolOp::And => op.values().first()?,
            _ => expr,
        };
        let ast::ExprKind::Call(test) = first.classify() else {
            return None;
        };
        let Some((ast::ExprKind::Name(param), class)) = test
            .arguments()
            .args()
            .as_array()
            .map(|[node0, node1]| (node0.classify(), node1))
        else {
            return None;
        };
        if param.id() != formal.name().as_str()
            || param.id() == "isinstance"
            || !test.arguments().keywords().is_empty()
            || !self
                .graph
                .reads_builtin(id.module, test.func(), "isinstance")
            || !narrowing::expression_assignments(expr).is_empty()
            || self.graph.resolve(id.module, class)
                != Some(Binding::Intrinsic(Intrinsic::AstClass(kind)))
        {
            return None;
        }
        Some(kind)
    }

    pub(super) fn syntax_edge(&mut self, test: ast::Expr<'_>, truth: bool) {
        match test.classify() {
            ast::ExprKind::UnaryOp(unary) if unary.op() == UnaryOp::Not => {
                self.syntax_edge(unary.operand(), !truth)
            }
            ast::ExprKind::BoolOp(op) if truth == (op.op() == ast::BoolOp::And) => {
                if narrowing::expression_assignments(test).is_empty() {
                    for item in op.values() {
                        self.syntax_edge(item, truth);
                    }
                }
            }
            ast::ExprKind::Call(call) if truth && call.arguments().keywords().is_empty() => {
                let Some(((ast::ExprKind::Attribute(field),), rest)) = call
                    .arguments()
                    .args()
                    .split_first_chunk()
                    .map(|([node0], tail)| ((node0.classify(),), tail))
                else {
                    return;
                };
                let Some(path) = self.syntax_path(field) else {
                    return;
                };
                let kind = match rest {
                    items0
                        if let Some([class]) = items0.as_array()
                            && self.unshadowed_builtin(call.func(), "isinstance") =>
                    {
                        let Some(Binding::Intrinsic(Intrinsic::AstClass(kind))) =
                            self.resolve(class)
                        else {
                            return;
                        };
                        kind
                    }
                    items0 if let Some([]) = items0.as_array() => {
                        let Some(kind) = self.syntax_predicate(call.func()) else {
                            return;
                        };
                        kind
                    }
                    _ => return,
                };
                self.narrowed.remember_path(path, python_ast::tree(kind));
            }
            _ => {}
        }
    }
}
