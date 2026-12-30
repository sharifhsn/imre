//! Prove a decorator leaves a module-level definition unchanged. A call with
//! arguments is inert only when both argument evaluation and binding are safe.

use super::{Binding, ModuleId, SourceGraph};
use ruff_python_ast as ast;
use ruff_text_size::Ranged;
use std::collections::HashSet;

fn identity(params: &ast::Parameters, body: &ast::Expr) -> bool {
    params.len() == 1
        && params.args.len() + params.posonlyargs.len() == 1
        && params.iter_non_variadic_params().next().is_some_and(|p| {
            p.default.is_none()
                && body
                    .as_name_expr()
                    .is_some_and(|n| n.id == p.name().as_str())
        })
}

fn factory(params: &ast::Parameters, call: &ast::ExprCall, body: &ast::Expr) -> bool {
    let ast::Expr::Lambda(lambda) = body else {
        return false;
    };
    let mut keys = HashSet::new();
    params.iter_non_variadic_params().next().is_none()
        && (call.arguments.args.is_empty() || params.vararg.is_some())
        && (call.arguments.keywords.is_empty() || params.kwarg.is_some())
        && call.arguments.args.iter().all(ast::Expr::is_literal_expr)
        && call.arguments.keywords.iter().all(|kw| {
            kw.arg
                .as_ref()
                .is_some_and(|name| keys.insert(name.as_str()))
                && kw.value.is_literal_expr()
        })
        && lambda
            .parameters
            .as_deref()
            .is_some_and(|p| identity(p, &lambda.body))
}

impl SourceGraph {
    pub(crate) fn identity_decorator(&self, module: ModuleId, decorator: &ast::Decorator) -> bool {
        let local = &self.modules[module];
        let expr = &decorator.expression;
        let callee = expr.as_call_expr().map_or(expr, |call| &*call.func);
        let Some(name) = callee.as_name_expr() else {
            return false;
        };
        let Some(Binding::Definition(id)) = self.resolve(module, callee) else {
            return false;
        };
        let source = &self.modules[id.module];
        let Some(f) = source.parsed.suite()[id.statement].as_function_def_stmt() else {
            return false;
        };
        if f.is_async
            || !f.decorator_list.is_empty()
            || f.type_params.is_some()
            || source.bindings.get(f.name.as_str()) != Some(&Binding::Definition(id))
            || local.bindings.get(name.id.as_str()) != Some(&Binding::Definition(id))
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
        let decorators = match &body[owner] {
            ast::Stmt::ClassDef(c) => &c.decorator_list,
            ast::Stmt::FunctionDef(f) => &f.decorator_list,
            _ => return false,
        };
        if !decorators.iter().any(|d| d.range() == decorator.range()) {
            return false;
        }
        if id.module == module {
            if id.statement >= owner || f.name.id != name.id {
                return false;
            }
        } else if !body[..owner].iter().any(|stmt| {
            matches!(stmt, ast::Stmt::ImportFrom(import)
                if !import.is_lazy && import.names.iter().any(|alias|
                    alias.asname.as_ref().unwrap_or(&alias.name).as_str() == name.id.as_str()
                        && self.session.has_import_binding(module,callee,alias.range(),&local.parsed)))
        }) {
            return false;
        }
        let [ast::Stmt::Return(ret)] = f.body.as_slice() else {
            return false;
        };
        let Some(value) = ret.value.as_deref() else {
            return false;
        };
        match expr {
            ast::Expr::Call(call) => factory(&f.parameters, call, value),
            _ => identity(&f.parameters, value),
        }
    }
}
