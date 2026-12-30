//! A private local can name a suspended native pipeline without an iterator object.

use super::*;
use ruff_python_ast::visitor::{Visitor, walk_expr, walk_stmt};

#[derive(Default)]
pub(super) struct Plan {
    sites: HashMap<TextRange, TextRange>,
    inputs: HashMap<TextRange, Option<Box<pipelines::Prepared>>>,
}

impl Plan {
    pub(super) fn is_empty(&self) -> bool {
        self.sites.is_empty()
    }

    pub(super) fn contains(&self, expr: &ast::Expr) -> bool {
        self.inputs.contains_key(&expr.range())
    }

    pub(super) fn take(&mut self, expr: &ast::Expr) -> Option<pipelines::Prepared> {
        self.inputs.get_mut(&expr.range())?.take().map(|v| *v)
    }

    pub(super) fn unconsumed(&self) -> Option<TextRange> {
        self.inputs
            .iter()
            .filter_map(|(&site, v)| v.is_some().then_some(site))
            .min_by_key(|site| site.start())
    }
}

/// Only a leftmost iterable is acquired once. An inner clause or filter
/// could run many times even if the name has only one syntactic use.
fn source<'a>(
    checker: &Checker<'_>,
    expr: &'a ast::Expr,
    iterable: bool,
) -> Option<&'a ast::ExprName> {
    match expr {
        ast::Expr::Name(name) if iterable => Some(name),
        ast::Expr::Generator(g) => source(checker, &g.generators.first()?.iter, true),
        ast::Expr::Call(call) => {
            let consumes = match call.func.as_name_expr()?.id.as_str() {
                name @ ("sum" | "any" | "all") if checker.unshadowed_builtin(&call.func, name) => {
                    true
                }
                // Look inside print(sum(g)). Only the inner call consumes g.
                // The outer callee is still resolved and evaluated normally.
                "print" => false,
                _ => return None,
            };
            source(checker, call.arguments.args.first()?, consumes)
        }
        _ => None,
    }
}

struct Uses<'a, 'm> {
    candidates: HashMap<&'a str, (TextRange, TextRange)>,
    module: &'m crate::modules::SourceModule,
}

impl<'a> Uses<'a, '_> {
    fn collect(&mut self, checker: &Checker<'_>, body: &'a [ast::Stmt]) {
        for (index, stmt) in body.iter().enumerate() {
            let assign = match stmt {
                // Check each suite separately. Creation and consumption
                // must stay adjacent on the same path. A loop could
                // reacquire a suspended input and is not traversed.
                ast::Stmt::If(branch) => {
                    self.collect(checker, &branch.body);
                    for clause in &branch.elif_else_clauses {
                        self.collect(checker, &clause.body);
                    }
                    continue;
                }
                ast::Stmt::With(w) => {
                    self.collect(checker, &w.body);
                    continue;
                }
                ast::Stmt::Try(t) => {
                    self.collect(checker, &t.body);
                    continue;
                }
                ast::Stmt::Assign(a) if !checker.module_scope && a.value.is_generator_expr() => a,
                ast::Stmt::Assign(a)
                    if !checker.classes.producer_items.is_empty()
                        && matches!(&*a.value, ast::Expr::Call(call)
                            if checker.generator_signature(checker.resolve(&call.func)).is_some()) =>
                {
                    a
                }
                _ => continue,
            };
            let [ast::Expr::Name(name)] = assign.targets.as_slice() else {
                continue;
            };
            let source = |expr: &'a ast::Expr, iterable| source(checker, expr, iterable);
            // Acquiring the generator remains at this assignment. Initializing
            // scalar counters in between cannot observe the private handle.
            let consumer = body[index + 1..].iter().find(|stmt| {
                !matches!(stmt, ast::Stmt::Assign(a)
                    if matches!(a.targets.as_slice(), [ast::Expr::Name(_)])
                        && matches!(&*a.value, ast::Expr::NumberLiteral(_)))
            });
            let reader = match consumer {
                Some(ast::Stmt::Assign(a)) => source(&a.value, false),
                Some(ast::Stmt::Return(r)) => r.value.as_deref().and_then(|v| source(v, false)),
                Some(ast::Stmt::Expr(e)) => source(&e.value, false),
                Some(ast::Stmt::For(f)) => source(&f.iter, true),
                _ => None,
            };
            if let Some(reader) = reader
                && reader.id == name.id
            {
                self.candidates
                    .insert(name.id.as_str(), (name.range(), reader.range()));
            }
        }
    }
}

impl<'ast> Visitor<'ast> for Uses<'_, '_> {
    fn visit_stmt(&mut self, stmt: &'ast ast::Stmt) {
        // These can introduce bindings or captures without Name expressions.
        match stmt {
            ast::Stmt::ClassDef(_)
            | ast::Stmt::FunctionDef(_)
            | ast::Stmt::Match(_)
            | ast::Stmt::Global(_)
            | ast::Stmt::Nonlocal(_)
            | ast::Stmt::TypeAlias(_) => self.candidates.clear(),
            ast::Stmt::Import(_) | ast::Stmt::ImportFrom(_) => {
                // The loader has proved a single inert binding and
                // recorded its actual local name, including any alias.
                // Unknown initializers remain a barrier to elision.
                if let Some(bound) = self.module.static_import_target(stmt) {
                    self.candidates.remove(bound);
                } else {
                    self.candidates.clear();
                }
            }
            ast::Stmt::Try(t) => {
                for ast::ExceptHandler::ExceptHandler(handler) in &t.handlers {
                    if let Some(name) = &handler.name {
                        self.candidates.remove(name.as_str());
                    }
                }
            }
            _ => {}
        }
        if !self.candidates.is_empty() {
            walk_stmt(self, stmt);
        }
    }

    fn visit_expr(&mut self, expr: &'ast ast::Expr) {
        if let ast::Expr::Name(name) = expr {
            let id = name.id.as_str();
            if matches!(id, "locals" | "vars" | "eval" | "exec") {
                self.candidates.clear();
            } else if let Some(&(store, load)) = self.candidates.get(id)
                && expr.range() != store
                && expr.range() != load
            {
                self.candidates.remove(id);
            }
        } else if matches!(expr, ast::Expr::Attribute(a) if matches!(a.attr.as_str(), "_getframe" | "currentframe" | "f_locals"))
        {
            self.candidates.clear();
        } else {
            walk_expr(self, expr);
        }
    }
}

impl Checker<'_> {
    pub(super) fn plan_named_generators(&mut self, body: &[ast::Stmt]) {
        let mut uses = Uses {
            candidates: HashMap::new(),
            module: &self.graph.modules[self.module],
        };
        uses.collect(self, body);
        if !uses.candidates.is_empty() {
            uses.visit_body(body);
            self.named_generators.sites = uses.candidates.into_values().collect();
        }
    }

    pub(super) fn name_generator(
        &mut self,
        target: &ast::ExprName,
        value: &ast::Expr,
        body: &mut Vec<Statement>,
    ) -> Result<bool, String> {
        let Some(&site) = self.named_generators.sites.get(&target.range()) else {
            return Ok(false);
        };
        let mut input = match value {
            ast::Expr::Generator(generator) => self.generator_input(generator, None, None, None)?,
            ast::Expr::Call(call)
                if self.generator_signature(self.resolve(&call.func)).is_some() =>
            {
                let Some(Iteration::Prepared(input)) =
                    self.pipeline_input(value, None, None, None)?
                else {
                    return Ok(false);
                };
                input
            }
            _ => return Ok(false),
        };
        // Exhaustion already clears the frame. A failed acquisition or pull
        // closes it too. A short circuit leaves it alive until function exit.
        let roots = std::mem::take(&mut input.clear);
        for step in [&mut input.evaluate, &mut input.next] {
            if crate::effects::may_raise_locally(step, self.types) {
                let mut cleanup: Vec<_> = roots.iter().copied().map(Statement::Clear).collect();
                cleanup.push(Statement::Raise(None));
                *step = vec![Statement::Try {
                    body: std::mem::take(step),
                    handlers: vec![ir::ExceptHandler {
                        matcher: ir::ExceptionMatcher::Any,
                        name: None,
                        body: cleanup,
                    }],
                    orelse: Vec::new(),
                    finalbody: Vec::new(),
                }];
            }
        }
        body.append(&mut input.evaluate);
        self.named_generators
            .inputs
            .insert(site, Some(Box::new(input)));
        Ok(true)
    }
}
