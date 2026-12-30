//! Conservative local None facts, independent of checked types and IR lowering.

use std::collections::{HashMap, HashSet};

use ruff_python_ast as ast;
use ruff_python_ast::visitor::{Visitor, walk_except_handler, walk_expr, walk_pattern, walk_stmt};
use ruff_text_size::{Ranged, TextRange};

#[derive(Clone, Copy)]
pub(crate) struct Branch<'a> {
    pub truth: bool,
    pub stable_selections: &'a HashSet<TextRange>,
    pub is_builtin_bool: &'a dyn Fn(&ast::Expr) -> bool,
}

impl Branch<'_> {
    fn negated(self) -> Self {
        Self {
            truth: !self.truth,
            ..self
        }
    }

    fn bool_arg(self, call: &ast::ExprCall) -> Option<&ast::Expr> {
        let [arg] = call.arguments.args.as_ref() else {
            return None;
        };
        (call.arguments.keywords.is_empty() && (self.is_builtin_bool)(&call.func)).then_some(arg)
    }
}

/// Return the other operand of a single identity test with None and whether it is present.
pub(crate) fn none_identity(compare: &ast::ExprCompare, truth: bool) -> Option<(&ast::Expr, bool)> {
    let present = match compare.ops.as_ref() {
        [ast::CmpOp::Is] => !truth,
        [ast::CmpOp::IsNot] => truth,
        _ => return None,
    };
    match compare.operands.as_ref() {
        [value, ast::Expr::NoneLiteral(_)] | [ast::Expr::NoneLiteral(_), value] => {
            Some((value, present))
        }
        _ => None,
    }
}

/// Returns facts guaranteed when `test` has the requested truth value.
/// A true fact means non-None. Only local names are eligible: attribute and
/// subscript values can change through aliases without rebinding the receiver.
pub(crate) fn facts(
    test: &ast::Expr,
    branch: Branch<'_>,
    always_truthy: &impl Fn(&str) -> bool,
) -> HashMap<String, bool> {
    let truth = branch.truth;
    match test {
        ast::Expr::Name(name) => {
            if truth || always_truthy(name.id.as_str()) {
                HashMap::from([(name.id.to_string(), truth)])
            } else {
                HashMap::new()
            }
        }
        ast::Expr::Named(named) => facts(&named.target, branch, always_truthy),
        ast::Expr::Call(call) if let Some(arg) = branch.bool_arg(call) => {
            facts(arg, branch, always_truthy)
        }
        ast::Expr::Compare(compare) => {
            let Some((value, present)) = none_identity(compare, truth) else {
                return HashMap::new();
            };
            let name = match value {
                ast::Expr::Name(name) => Some(name),
                ast::Expr::Named(named) => match &*named.target {
                    ast::Expr::Name(name) => Some(name),
                    _ => None,
                },
                _ => None,
            };
            name.map_or_else(HashMap::new, |name| {
                HashMap::from([(name.id.to_string(), present)])
            })
        }
        ast::Expr::UnaryOp(unary) if unary.op == ast::UnaryOp::Not => {
            facts(&unary.operand, branch.negated(), always_truthy)
        }
        ast::Expr::BoolOp(boolean)
            if (boolean.op == ast::BoolOp::And && truth)
                || (boolean.op == ast::BoolOp::Or && !truth) =>
        {
            let mut result = HashMap::new();
            let mut conflicting = HashSet::new();
            for value in &boolean.values {
                // A later operand can replace the value observed by an earlier
                // test, even when that operand contributes no None fact itself.
                for name in expression_assignments(value) {
                    result.remove(&name);
                    conflicting.remove(&name);
                }
                for (name, present) in facts(value, branch, always_truthy) {
                    if let Some(previous) = result.insert(name.clone(), present)
                        && previous != present
                    {
                        conflicting.insert(name);
                    }
                }
            }
            for name in conflicting {
                result.remove(&name);
            }
            result
        }
        _ => HashMap::new(),
    }
}

/// Finds possible writes, including writes escaping comprehensions and generators.
pub(crate) fn expression_assignments(expression: &ast::Expr) -> HashSet<String> {
    struct Writes(HashSet<String>);
    impl<'a> Visitor<'a> for Writes {
        fn visit_expr(&mut self, expression: &'a ast::Expr) {
            match expression {
                ast::Expr::Named(value) => {
                    if let Some(name) = value.target.as_name_expr() {
                        self.0.insert(name.id.to_string());
                    }
                    self.visit_expr(&value.value);
                }
                ast::Expr::Lambda(lambda) => imre_ast::visit_lambda_defaults(self, lambda),
                _ => walk_expr(self, expression),
            }
        }
    }
    let mut writes = Writes(HashSet::new());
    writes.visit_expr(expression);
    writes.0
}

/// Names written on every normally completed path, optionally restricted to a
/// boolean result. Later short-circuit operands and empty displays do not run
/// on every path; a true `and` or false `or` proves all of its operands ran.
pub(crate) fn guaranteed_assignments(
    expression: &ast::Expr,
    branch: Option<Branch<'_>>,
) -> HashSet<String> {
    let truth = branch.map(|b| b.truth);
    match expression {
        ast::Expr::Call(call) if let Some(arg) = branch.and_then(|b| b.bool_arg(call)) => {
            guaranteed_assignments(arg, branch)
        }
        ast::Expr::Named(value) => {
            let mut names = guaranteed_assignments(&value.value, None);
            // A short circuit returns the operand that stopped it. Retesting an
            // immutable scalar cannot reverse its truth, so the suffix must have run.
            if let Some(branch) = branch
                && let ast::Expr::BoolOp(boolean) = value.value.as_ref()
                && branch.truth == (boolean.op == ast::BoolOp::And)
                && branch.stable_selections.contains(&value.range())
            {
                for operand in &boolean.values[1..] {
                    names.extend(guaranteed_assignments(operand, None));
                }
            }
            if let ast::Expr::Name(name) = &*value.target {
                names.insert(name.id.to_string());
            }
            names
        }
        ast::Expr::UnaryOp(value) if value.op == ast::UnaryOp::Not => {
            guaranteed_assignments(&value.operand, branch.map(Branch::negated))
        }
        ast::Expr::BoolOp(value) => {
            if truth == Some(value.op == ast::BoolOp::And) {
                value
                    .values
                    .iter()
                    .flat_map(|value| guaranteed_assignments(value, branch))
                    .collect()
            } else {
                guaranteed_assignments(&value.values[0], None)
            }
        }
        ast::Expr::Compare(value) => value
            .operands
            .iter()
            .take(if truth == Some(true) {
                value.operands.len()
            } else {
                2
            })
            .flat_map(|value| guaranteed_assignments(value, None))
            .collect(),
        ast::Expr::If(value) => {
            let mut names = guaranteed_assignments(&value.test, None);
            let yes = guaranteed_assignments(&value.body, branch);
            let no = guaranteed_assignments(&value.orelse, branch);
            names.extend(yes.intersection(&no).cloned());
            names
        }
        expr if let Some(plan) = imre_ast::comprehension::Plan::from_expr(expr) => {
            guaranteed_assignments(plan.outer, None)
        }
        _ => {
            struct Children(HashSet<String>);
            impl<'a> Visitor<'a> for Children {
                fn visit_expr(&mut self, expression: &'a ast::Expr) {
                    self.0.extend(guaranteed_assignments(expression, None));
                }
            }
            let mut children = Children(HashSet::new());
            match expression {
                ast::Expr::Lambda(lambda) => imre_ast::visit_lambda_defaults(&mut children, lambda),
                _ => walk_expr(&mut children, expression),
            }
            children.0
        }
    }
}

/// Finds local stores anywhere in a loop body, including its branches and loops.
/// Callers must invalidate these names' incoming facts before checking a loop:
/// later iterations can observe a value written on an earlier backedge.
pub(crate) fn assigned_names(body: &[ast::Stmt]) -> HashSet<String> {
    let mut names = HashSet::new();
    visit_assignments(body, &mut |name, _| {
        names.insert(name.to_string());
    });
    names
}

/// Report each written name as it is encountered. A named handler or an
/// explicit deletion can also clear a binding on the next loop iteration.
pub(crate) fn visit_assignments(
    body: &[ast::Stmt],
    store: &mut dyn FnMut(&str, Option<ast::Operator>),
) -> bool {
    let mut visitor = Assignments {
        store,
        may_delete: false,
    };
    visitor.visit_body(body);
    visitor.may_delete
}

struct Assignments<'a> {
    store: &'a mut dyn FnMut(&str, Option<ast::Operator>),
    may_delete: bool,
}

impl<'a> Visitor<'a> for Assignments<'_> {
    fn visit_stmt(&mut self, statement: &'a ast::Stmt) {
        match statement {
            ast::Stmt::FunctionDef(function) => (self.store)(function.name.as_str(), None),
            ast::Stmt::AugAssign(assign) if let Some(name) = assign.target.as_name_expr() => {
                (self.store)(name.id.as_str(), Some(assign.op));
                self.visit_expr(&assign.value);
            }
            _ => {
                self.may_delete |= statement.is_delete_stmt();
                walk_stmt(self, statement);
            }
        }
    }

    fn visit_pattern(&mut self, pattern: &'a ast::Pattern) {
        let name = match pattern {
            ast::Pattern::MatchAs(pattern) => pattern.name.as_ref(),
            ast::Pattern::MatchStar(pattern) => pattern.name.as_ref(),
            ast::Pattern::MatchMapping(pattern) => pattern.rest.as_ref(),
            _ => None,
        };
        if let Some(name) = name {
            (self.store)(name.as_str(), None);
        }
        walk_pattern(self, pattern);
    }

    fn visit_expr(&mut self, expression: &'a ast::Expr) {
        if matches!(expression, ast::Expr::Lambda(_)) {
            return;
        }
        if let ast::Expr::Name(name) = expression
            && name.ctx == ast::ExprContext::Store
        {
            (self.store)(name.id.as_str(), None);
        }
        walk_expr(self, expression);
    }

    fn visit_comprehension(&mut self, clause: &'a ast::Comprehension) {
        // Iteration targets are local to the comprehension. Named expressions in
        // the iterable, filters and element still write to the enclosing scope.
        self.visit_expr(&clause.iter);
        for condition in &clause.ifs {
            self.visit_expr(condition);
        }
    }

    fn visit_except_handler(&mut self, handler: &'a ast::ExceptHandler) {
        let ast::ExceptHandler::ExceptHandler(handler_) = handler;
        if let Some(name) = &handler_.name {
            self.may_delete = true;
            (self.store)(name.as_str(), None);
        }
        walk_except_handler(self, handler);
    }
}

/// Explicit local deletions and the implicit deletion of handler targets can
/// invalidate a binding that existed on entry.
/// An outer handler cannot assume such a local survived the protected body.
pub(crate) fn deleted_names(body: &[ast::Stmt]) -> HashSet<String> {
    protected_deletions(body).0
}

pub(crate) fn protected_deletions(body: &[ast::Stmt]) -> (HashSet<String>, bool) {
    struct Deletions(HashSet<String>, bool);
    impl<'a> Visitor<'a> for Deletions {
        // A Python expression cannot contain a del statement or an exception handler.
        fn visit_expr(&mut self, _expression: &'a ast::Expr) {}

        fn visit_stmt(&mut self, statement: &'a ast::Stmt) {
            if statement.is_raise_stmt() {
                self.1 = true;
            } else if let ast::Stmt::Delete(delete) = statement {
                self.0.extend(
                    delete
                        .targets
                        .iter()
                        .filter_map(|target| target.as_name_expr().map(|name| name.id.to_string())),
                );
            } else if !matches!(
                statement,
                ast::Stmt::FunctionDef(_) | ast::Stmt::ClassDef(_)
            ) {
                walk_stmt(self, statement);
            }
        }

        fn visit_except_handler(&mut self, handler: &'a ast::ExceptHandler) {
            let ast::ExceptHandler::ExceptHandler(handler_) = handler;
            if let Some(name) = &handler_.name {
                self.0.insert(name.to_string());
            }
            walk_except_handler(self, handler);
        }
    }
    let mut visitor = Deletions(HashSet::new(), false);
    for statement in body {
        visitor.visit_stmt(statement);
    }
    (visitor.0, visitor.1)
}
