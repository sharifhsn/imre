//! A syntax edge is immutable: the operations exposed on arena nodes never
//! replace child nodes. Remember a successful class check on a local path
//! until control flow loses the proof or the root is rebound. No field
//! values are cached and no runtime dictionaries are needed.
use super::*;
use imre_ast::python_ast::{AstType as Shape, Kind};

impl Checker<'_> {
    fn syntax_path(&self, last: &ast::ExprAttribute) -> Option<(usize, Vec<String>)> {
        let mut field = last;
        let mut path = Vec::new();
        loop {
            path.push(field.attr.to_string());
            match &*field.value {
                ast::Expr::Name(name) => {
                    let slot = *self.names.get(name.id.as_str())?;
                    if !matches!(self.locals[slot], Type::PythonAst(_)) {
                        return None;
                    }
                    path.reverse();
                    return Some((slot, path));
                }
                ast::Expr::Attribute(parent) => field = parent,
                _ => return None,
            }
        }
    }

    pub(super) fn syntax_projection(&self, field: &ast::ExprAttribute, value: Expr) -> Expr {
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
    fn syntax_predicate(&self, function: &ast::Expr) -> Option<Kind> {
        let name = function.as_name_expr()?;
        if self.names.contains_key(name.id.as_str())
            || self.local_function_binding(function).is_some()
        {
            return None;
        }
        let Binding::Definition(id) = self.resolve(function)? else {
            return None;
        };
        let ast::Stmt::FunctionDef(f) = self.graph.modules[id.module]
            .parsed
            .suite()
            .get(id.statement)?
        else {
            return None;
        };
        let [formal] = f.parameters.args.as_slice() else {
            return None;
        };
        if f.parameters.len() != 1
            || !f.decorator_list.is_empty()
            || f.is_async
            || f.type_params.is_some()
        {
            return None;
        }
        let ast::Expr::Subscript(result) = f.returns.as_deref()? else {
            return None;
        };
        if self.graph.resolve_type(id.module, &result.value)
            != Some(Binding::Intrinsic(Intrinsic::Declaration(
                "typing.TypeGuard",
            )))
        {
            return None;
        }
        let Binding::Intrinsic(Intrinsic::AstClass(kind)) =
            self.graph.resolve_type(id.module, &result.slice)?
        else {
            return None;
        };
        let ret = match f.body.as_slice() {
            [ast::Stmt::Return(ret)] => ret,
            [ast::Stmt::Expr(doc), ast::Stmt::Return(ret)]
                if doc.value.is_string_literal_expr() =>
            {
                ret
            }
            _ => return None,
        };
        let expr = ret.value.as_deref()?;
        let first = match expr {
            ast::Expr::BoolOp(op) if op.op == ast::BoolOp::And => op.values.first()?,
            _ => expr,
        };
        let ast::Expr::Call(test) = first else {
            return None;
        };
        let [ast::Expr::Name(param), class] = test.arguments.args.as_ref() else {
            return None;
        };
        if param.id.as_str() != formal.name().as_str()
            || param.id == "isinstance"
            || !test.arguments.keywords.is_empty()
            || !self
                .graph
                .reads_builtin(id.module, &test.func, "isinstance")
            || !narrowing::expression_assignments(expr).is_empty()
            || self.graph.resolve(id.module, class)
                != Some(Binding::Intrinsic(Intrinsic::AstClass(kind)))
        {
            return None;
        }
        Some(kind)
    }

    pub(super) fn syntax_edge(&mut self, test: &ast::Expr, truth: bool) {
        match test {
            ast::Expr::UnaryOp(unary) if unary.op == UnaryOp::Not => {
                self.syntax_edge(&unary.operand, !truth)
            }
            ast::Expr::BoolOp(op) if truth == (op.op == ast::BoolOp::And) => {
                if narrowing::expression_assignments(test).is_empty() {
                    for item in &op.values {
                        self.syntax_edge(item, truth);
                    }
                }
            }
            ast::Expr::Call(call) if truth && call.arguments.keywords.is_empty() => {
                let [ast::Expr::Attribute(field), rest @ ..] = call.arguments.args.as_ref() else {
                    return;
                };
                let Some(path) = self.syntax_path(field) else {
                    return;
                };
                let kind = match rest {
                    [class] if self.unshadowed_builtin(&call.func, "isinstance") => {
                        let Some(Binding::Intrinsic(Intrinsic::AstClass(kind))) =
                            self.resolve(class)
                        else {
                            return;
                        };
                        kind
                    }
                    [] => {
                        let Some(kind) = self.syntax_predicate(&call.func) else {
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
