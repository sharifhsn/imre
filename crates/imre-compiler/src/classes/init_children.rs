//! Bound a construction cycle without permitting reads from a partial owner.
//!
//! A fresh child may retain its owner if the reference cannot be used until
//! the entire child list has been installed as the last required field.
//! Keep the ordinary comprehension, constructor calls and field stores.

use super::*;

pub(super) fn stores_backrefs(
    graph: &SourceGraph,
    owner: DefinitionId,
    initializer: &ast::StmtFunctionDef,
    receiver: &str,
    value: &ast::Expr,
) -> bool {
    let ast::Expr::ListComp(comp) = value else {
        return false;
    };
    let [clause] = comp.generators.as_slice() else {
        return false;
    };
    let (Some(index), Some(range), Some(call)) = (
        clause.target.as_name_expr(),
        clause.iter.as_call_expr(),
        comp.elt.as_call_expr(),
    ) else {
        return false;
    };
    let Some(class) = call.func.as_name_expr() else {
        return false;
    };
    let name = class.id.as_str();
    let shadows = |n: &str| n == name || n == "range";
    if clause.is_async
        || !clause.ifs.is_empty()
        || index.id == receiver
        || index.id == name
        || !graph.reads_builtin(owner.module, &range.func, "range")
        || !range.arguments.keywords.is_empty()
        || ast::helpers::any_over_expr(&clause.iter, |e| {
            matches!(e, ast::Expr::Name(n) if n.id == receiver) || e.is_named_expr()
        })
        || !call.arguments.keywords.is_empty()
        || !matches!(call.arguments.args.as_ref(), [ast::Expr::Name(parent), ast::Expr::Name(i)]
            if parent.id == receiver && i.id == index.id)
        || initializer
            .parameters
            .iter()
            .any(|p| shadows(p.name().as_str()))
        || crate::narrowing::assigned_names(&initializer.body)
            .iter()
            .any(|s| shadows(s))
    {
        return false;
    }
    let Some(Binding::Definition(child)) = graph.resolve(owner.module, &call.func) else {
        return false;
    };
    if child.module != owner.module || child.statement >= owner.statement {
        return false;
    }
    let Some(ast::Stmt::ClassDef(node)) = graph.modules[child.module]
        .parsed
        .suite()
        .get(child.statement)
    else {
        return false;
    };
    if node.name.as_str() != name
        || !node.decorator_list.is_empty()
        || node.arguments.as_ref().is_some_and(|a| !a.is_empty())
    {
        return false;
    }
    // No descriptors, custom allocation, or finalizers, including those
    // invoked while unwinding after a failed element construction.
    let mut constructor = None;
    for stmt in &node.body {
        match stmt {
            ast::Stmt::FunctionDef(method) if method.decorator_list.is_empty() => {
                match method.name.as_str() {
                    "__init__" if constructor.is_none() => constructor = Some(method),
                    "__init__" | "__new__" | "__del__" | "__setattr__" | "__getattribute__" => {
                        return false;
                    }
                    _ => (),
                }
            }
            ast::Stmt::Pass(_) => (),
            ast::Stmt::Expr(s) if s.value.is_string_literal_expr() => (),
            _ => return false,
        }
    }
    constructor.is_some_and(stores_only)
}

fn stores_only(init: &ast::StmtFunctionDef) -> bool {
    if init.is_async
        || init.parameters.len() != 3
        || !init.parameters.kwonlyargs.is_empty()
        || imre_ast::code_flags::is_generator(&init.body)
    {
        return false;
    }
    let mut params = init.parameters.iter_non_variadic_params();
    let (Some(child), Some(parent), Some(_)) = (params.next(), params.next(), params.next()) else {
        return false;
    };
    let this = child.name().as_str();
    let owner = parent.name().as_str();
    let mut stored = false;
    for stmt in &init.body {
        if matches!(stmt, ast::Stmt::Pass(_))
            || matches!(stmt, ast::Stmt::Expr(s) if s.value.is_string_literal_expr())
        {
            continue;
        }
        let Some(([target], value)) = initializer_assignment(init, stmt) else {
            return false;
        };
        if receiver_field(target, this).is_none_or(|field| field.starts_with("__")) {
            return false;
        }
        if !stored && matches!(value, ast::Expr::Name(n) if n.id == owner) {
            stored = true;
        } else if ast::helpers::any_over_expr(value, |expr| {
            matches!(expr, ast::Expr::Name(n) if n.id == this || n.id == owner || matches!(n.id.as_str(), "locals" | "vars" | "super"))
                || matches!(
                    expr,
                    ast::Expr::Named(_) | ast::Expr::Lambda(_) | ast::Expr::Generator(_)
                )
        }) {
            return false;
        }
    }
    stored
}

#[cfg(test)]
mod tests {
    use super::*;

    fn source(child: &str, body: &str) -> String {
        format!(
            "class Element:\n    def __init__(self, group, pos):\n        self.group = group\n        self.index = {child}\nclass Group:\n    def __init__(self):\n        {body}\n"
        )
    }

    #[test]
    fn a_deferred_child_back_reference_needs_the_final_slot() {
        let assignment = "self.items = [Element(self, i) for i in range(2)]";
        let src = source("pos", assignment);
        let graph = SourceGraph::single(&src).unwrap();
        let classes = Classes::collect(&graph).unwrap();
        assert!(classes.definitions[1].init_exposes_self);
        for child in [
            "group.items",
            "observe(group)",
            "observe(self)",
            "self.group",
            "group",
            "locals()",
        ] {
            let src = source(child, assignment);
            let graph = SourceGraph::single(&src).unwrap();
            assert!(Classes::collect(&graph).is_err(), "accepted {child}");
        }
        for body in [
            format!("{assignment}\n        self.extra = True"),
            format!("Element = factory\n        {assignment}"),
            assignment.replace("range(2)", "range(self)"),
            assignment.replace("for i", "for Element"),
            assignment.replace("self, i", "self, self"),
        ] {
            let src = source("pos", &body);
            let graph = SourceGraph::single(&src).unwrap();
            assert!(Classes::collect(&graph).is_err(), "accepted {body}");
        }
    }
}
