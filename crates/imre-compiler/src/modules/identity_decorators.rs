//! Prove a decorator leaves a module-level definition unchanged. A call with
//! arguments is inert only when both argument evaluation and binding are safe.

use super::{Binding, ModuleId, SourceGraph};
use ruff_python_ast as ast;
use ruff_text_size::Ranged;
use std::collections::HashSet;

fn identity(params: ast::Parameters<'_>, body: ast::Expr<'_>) -> bool {
    params.len() == 1
        && params.iter_positionals().count() == 1
        && params.iter_non_variadic().next().is_some_and(|p| {
            p.default().is_none()
                && body
                    .as_name_expr()
                    .is_some_and(|n| n.id() == p.name().as_str())
        })
}

fn factory(params: ast::Parameters<'_>, call: ast::ExprCall<'_>, body: ast::Expr<'_>) -> bool {
    let ast::ExprKind::Lambda(lambda) = body.classify() else {
        return false;
    };
    let mut keys = HashSet::new();
    params.iter_non_variadic().next().is_none()
        && (call.arguments().args().is_empty() || params.first_vararg().is_some())
        && (call.arguments().keywords().is_empty() || params.last_kwarg().is_some())
        && call
            .arguments()
            .args()
            .iter()
            .all(ast::Expr::is_literal_expr)
        && call.arguments().keywords().iter().all(|kw| {
            kw.arg()
                .as_ref()
                .is_some_and(|name| keys.insert(name.as_str()))
                && kw.value().is_literal_expr()
        })
        && lambda
            .parameters()
            .is_some_and(|p| identity(p, lambda.body()))
}

impl SourceGraph {
    pub(crate) fn identity_decorator(
        &self,
        module: ModuleId,
        decorator: ast::Decorator<'_>,
    ) -> bool {
        let local = &self.modules[module];
        let expr = decorator.expression();
        let callee = expr.as_call_expr().map_or(expr, |call| call.func());
        let Some(name) = callee.as_name_expr() else {
            return false;
        };
        let Some(Binding::Definition(id)) = self.resolve(module, callee) else {
            return false;
        };
        let source = &self.modules[id.module];
        let Some(f) = source
            .parsed
            .suite()
            .at(id.statement)
            .as_function_def_stmt()
        else {
            return false;
        };
        if f.is_async()
            || !f.decorator_list().is_empty()
            || f.type_params().is_some()
            || source.bindings.get(f.name().as_str()) != Some(&Binding::Definition(id))
            || local.bindings.get(name.id()) != Some(&Binding::Definition(id))
        {
            return false;
        }
        // The expression must read an existing global. Methods and nested
        // definitions may have intervening class or closure bindings.
        let body = local.parsed.suite();
        let index = body.partition_point(|stmt| stmt.start() <= decorator.start());
        let Some(owner) = index.checked_sub(1) else {
            return false;
        };
        let decorators = match body.at(owner).classify() {
            ast::StmtKind::ClassDef(c) => &c.decorator_list(),
            ast::StmtKind::FunctionDef(f) => &f.decorator_list(),
            _ => return false,
        };
        if !decorators.iter().any(|d| d.range() == decorator.range()) {
            return false;
        }
        if id.module == module {
            if id.statement >= owner || f.name().id() != name.id() {
                return false;
            }
        } else if !body.slice(..owner).iter().any(|stmt| {
            matches!(stmt.classify(), ast::StmtKind::ImportFrom(import)
                if !import.is_lazy() && import.names().iter().any(|alias|
                    alias.asname().as_ref().unwrap_or(&alias.name()).as_str() == name.id()
                        && self.session.has_binding_at(module,callee,alias.range(),&local.parsed)))
        }) {
            return false;
        }
        let Some([ast::StmtKind::Return(ret)]) = f
            .body()
            .as_array()
            .map(|nodes| nodes.map(|node| node.classify()))
        else {
            return false;
        };
        let Some(value) = ret.value() else {
            return false;
        };
        match expr.classify() {
            ast::ExprKind::Call(call) => factory(f.parameters(), call, value),
            _ => identity(f.parameters(), value),
        }
    }
}
