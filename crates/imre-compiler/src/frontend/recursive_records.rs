//! A direct optional link stored from a constructor parameter can point
//! only to a previously constructed record if there is no later writer.

use super::*;
use ruff_python_ast::visitor::{Visitor, walk_expr};

impl ClassInfo<'_> {
    pub(super) fn only_earlier_children(&self, graph: &SourceGraph, owner: usize) -> bool {
        let class = &self.declarations.definitions[owner];
        // A mutable container or a second record type could hide a back
        // edge. Only child links and scalar or not-yet-inferred fields
        // are admitted. validate_fields repeats after inference changes.
        if self.fields[owner].iter().any(|&ty| {
            let ty = self.types.payload(ty).unwrap_or(ty);
            ty != Type::Class(owner)
                && !matches!(
                    ty,
                    Type::Int
                        | Type::Float
                        | Type::Bool
                        | Type::None
                        | Type::Str
                        | Type::Bytes
                        | Type::Unrepresented
                )
        }) {
            return false;
        }
        let [init] = class.methods.as_slice() else {
            return false;
        };
        let parameters = &init.parameters;
        if class.initializer != Some(0)
            || !class.node.decorator_list.is_empty()
            || class.generated_initializer
            || class.dataclass.is_some()
            || class.node.body.len() != 1
            || !class.bases.is_empty()
            || !self.types.concrete_subclasses(owner).is_empty()
            || !init.decorator_list.is_empty()
            || !parameters.posonlyargs.is_empty()
            || parameters.vararg.is_some()
            || parameters.kwarg.is_some()
            || !parameters.kwonlyargs.is_empty()
            || parameters.args.len() != class.fields.len() + 1
            || init.body.len() != class.fields.len()
        {
            return false;
        }
        let mut stores = HashMap::new();
        let receiver = parameters.args[0].name();
        for (i, statement) in init.body.iter().enumerate() {
            let ast::Stmt::Assign(a) = statement else {
                return false;
            };
            let [ast::Expr::Attribute(attr)] = a.targets.as_slice() else {
                return false;
            };
            let parameter = &parameters.args[i + 1];
            if !matches!(attr.value.as_ref(), ast::Expr::Name(n) if n.id.as_str() == receiver.as_str())
                || !matches!(a.value.as_ref(), ast::Expr::Name(n) if n.id.as_str() == parameter.name().as_str())
                || !matches!(
                    parameter.default.as_deref(),
                    Some(ast::Expr::NoneLiteral(_))
                )
                || stores.insert(attr.attr.as_str(), attr.range()).is_some()
            {
                return false;
            }
        }
        if class
            .fields
            .iter()
            .any(|field| !stores.contains_key(field.name.as_str()))
        {
            return false;
        }
        for (module, unit) in graph.modules.iter().enumerate() {
            if !unit.is_program_source() {
                continue;
            }
            let mut scan = Writers {
                stores: &stores,
                local: module == class.definition.module,
                found: false,
            };
            scan.visit_body(&unit.parsed.syntax().body);
            if scan.found {
                return false;
            }
        }
        true
    }
}

struct Writers<'a> {
    stores: &'a HashMap<&'a str, TextRange>,
    local: bool,
    found: bool,
}

impl<'a> Visitor<'a> for Writers<'_> {
    fn visit_expr(&mut self, expr: &'a ast::Expr) {
        match expr {
            ast::Expr::Attribute(attr) => {
                let id = attr.attr.as_str();
                self.found |= matches!(id, "__init__" | "__setattr__" | "__delattr__" | "__dict__")
                    || (attr.ctx != ast::ExprContext::Load
                        && self
                            .stores
                            .get(id)
                            .is_some_and(|&range| !self.local || range != attr.range()));
            }
            ast::Expr::Name(name)
                if matches!(
                    name.id.as_str(),
                    "setattr" | "delattr" | "getattr" | "vars" | "exec" | "eval"
                ) =>
            {
                self.found = true
            }
            _ => {}
        }
        if !self.found {
            walk_expr(self, expr);
        }
    }
}

/// A recursive method can block the first call that supplies an
/// argument type. Two local facts can establish its result in advance:
/// no value returns, or following a typed link until reaching its owner.
/// The ordinary checker still verifies each call, assignment and exit.
pub(super) fn method_result(
    function: &ast::StmtFunctionDef,
    classes: &ClassInfo,
    owner: usize,
) -> Option<Type> {
    use ruff_python_ast::visitor::walk_stmt;

    if function.is_async
        || function.returns.is_some()
        || !function.decorator_list.is_empty()
        || imre_ast::code_flags::is_generator(&function.body)
    {
        return None;
    }
    struct Flow<'a> {
        method: &'a str,
        calls: bool,
        returns: Vec<Option<&'a ast::Expr>>,
    }
    impl<'a> Visitor<'a> for Flow<'a> {
        fn visit_stmt(&mut self, stmt: &'a ast::Stmt) {
            match stmt {
                ast::Stmt::ClassDef(_) | ast::Stmt::FunctionDef(_) => return,
                ast::Stmt::Return(ret) => self.returns.push(ret.value.as_deref()),
                _ => {}
            }
            walk_stmt(self, stmt);
        }

        fn visit_expr(&mut self, expr: &'a ast::Expr) {
            if let Some(call) = expr.as_call_expr()
                && call
                    .func
                    .as_attribute_expr()
                    .is_some_and(|a| a.attr.as_str() == self.method)
            {
                self.calls = true;
            }
            walk_expr(self, expr);
        }
    }
    let mut flow = Flow {
        method: function.name.as_str(),
        calls: false,
        returns: Vec::new(),
    };
    flow.visit_body(&function.body);
    if !flow.calls {
        return None;
    }
    if flow
        .returns
        .iter()
        .all(|ret| ret.is_none_or(ast::Expr::is_none_literal_expr))
    {
        return Some(Type::None);
    }
    let class = &classes.declarations.definitions[owner];
    if !class.bases.is_empty() || classes.has_concrete_subclasses(owner) {
        return None;
    }
    let first = function
        .parameters
        .iter_non_variadic_params()
        .next()?
        .name()
        .as_str();
    let ast::Stmt::Assign(initial) = function.body.first()? else {
        return None;
    };
    let [ast::Expr::Name(local)] = initial.targets.as_slice() else {
        return None;
    };
    let field = crate::classes::receiver_field(&initial.value, first)?;
    let link = classes.setup_fields[owner].get(field)?;
    if link.ty != Type::Class(owner) || link.shared.is_some() {
        return None;
    }
    if !matches!(function.body.last(), Some(ast::Stmt::Return(_)))
        || !flow
            .returns
            .iter()
            .all(|ret| matches!(ret, Some(ast::Expr::Name(name)) if name.id == local.id))
    {
        return None;
    }
    Some(Type::Class(owner))
}

/// A direct constructor in both arms gives a type before visiting
/// recursive arguments. Both arms are still checked in full.
pub(super) fn conditional_constructor(
    function: &ast::StmtFunctionDef,
    graph: &SourceGraph,
    module: ModuleId,
    classes: &Classes,
) -> Option<Type> {
    let [ast::Stmt::Return(ret)] = function.body.as_slice() else {
        return None;
    };
    let ast::Expr::If(branch) = ret.value.as_deref()? else {
        return None;
    };
    let lookup = |expr: &ast::Expr| {
        let ast::Expr::Call(call) = expr else {
            return None;
        };
        // A local parameter can hide a class with the same module name.
        let ast::Expr::Name(name) = call.func.as_ref() else {
            return None;
        };
        if function
            .parameters
            .iter()
            .any(|p| p.name().as_str() == name.id.as_str())
        {
            return None;
        }
        let Binding::Definition(def) = graph.resolve(module, &call.func)? else {
            return None;
        };
        classes.ids.get(&def).copied()
    };
    let owner = lookup(&branch.body)?;
    (owner == lookup(&branch.orelse)?).then_some(Type::Class(owner))
}

/// A literal leaf and an integer expression composed solely of literals
/// and direct recursive results determine a fold's result before its
/// argument types have converged. Every return is subsequently checked.
pub(super) fn integer_fold(
    function: &ast::StmtFunctionDef,
    graph: &SourceGraph,
    module: ModuleId,
) -> bool {
    fn value(expr: &ast::Expr, name: &str, calls: &mut usize) -> bool {
        match expr {
            ast::Expr::NumberLiteral(n) => matches!(n.value, ast::Number::Int(_)),
            ast::Expr::Call(call) if matches!(call.func.as_ref(), ast::Expr::Name(n) if n.id.as_str()==name) =>
            {
                *calls += 1;
                true
            }
            ast::Expr::BinOp(bin)
                if matches!(
                    bin.op,
                    ast::Operator::Add | ast::Operator::Sub | ast::Operator::Mult
                ) =>
            {
                value(&bin.left, name, calls) && value(&bin.right, name, calls)
            }
            _ => false,
        }
    }
    let name = function.name.as_str();
    let Some(Binding::Definition(id)) = graph.modules[module].bindings.get(name) else {
        return false;
    };
    if id.module != module
        || graph.modules[module].parsed.syntax().body[id.statement].range() != function.range()
        || function.is_async
        || !function.decorator_list.is_empty()
        || function
            .parameters
            .iter()
            .any(|p| p.name().as_str() == name)
    {
        return false;
    }
    let (prefix, branch, fallback) = match function.body.as_slice() {
        [prefix @ .., ast::Stmt::If(branch), ast::Stmt::Return(last)]
            if branch.elif_else_clauses.is_empty() =>
        {
            (prefix, branch, last)
        }
        [prefix @ .., ast::Stmt::If(branch)] => {
            let [otherwise] = branch.elif_else_clauses.as_slice() else {
                return false;
            };
            let [ast::Stmt::Return(last)] = otherwise.body.as_slice() else {
                return false;
            };
            if otherwise.test.is_some() {
                return false;
            }
            (prefix, branch, last)
        }
        _ => return false,
    };
    if !prefix.iter().all(|s| matches!(s, ast::Stmt::Assign(_)))
        || narrowing::assigned_names(&function.body).contains(name)
    {
        return false;
    }
    let [ast::Stmt::Return(leaf)] = branch.body.as_slice() else {
        return false;
    };
    let (Some(base), Some(step)) = (leaf.value.as_deref(), fallback.value.as_deref()) else {
        return false;
    };
    let mut calls = 0;
    matches!(base, ast::Expr::NumberLiteral(n) if matches!(n.value, ast::Number::Int(_)))
        && value(step, name, &mut calls)
        && calls > 0
}

#[cfg(test)]
mod tests {
    use crate::{CompileOptions, compile};

    #[test]
    fn a_link_can_store_an_earlier_owner_but_cannot_be_written_again() {
        let setup = "class Link:\n    def __init__(self, child=None):\n        self.child = child\na = Link()\nb = Link(a)\n";
        compile(setup, &CompileOptions::default()).unwrap();
        for edit in [
            "a.child = b",
            "u = a\nu.child = b",
            "a.__init__(b)",
            "initialize = Link.__init__\ninitialize(a, b)",
            "setattr(a, 'child', b)",
            "def connect(a: Link, b: Link):\n    a.child = b\nconnect(a, b)",
        ] {
            let source = format!("{setup}{edit}\n");
            assert!(
                compile(&source, &CompileOptions::default()).is_err(),
                "{source}"
            );
        }
    }
}
