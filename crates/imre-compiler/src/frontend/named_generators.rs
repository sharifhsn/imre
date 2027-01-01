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

    pub(super) fn contains(&self, expr: ast::Expr<'_>) -> bool {
        self.inputs.contains_key(&expr.range())
    }

    pub(super) fn take(&mut self, expr: ast::Expr<'_>) -> Option<pipelines::Prepared> {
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
    expr: ast::Expr<'a>,
    iterable: bool,
) -> Option<ast::ExprName<'a>> {
    match expr.classify() {
        ast::ExprKind::Name(name) if iterable => Some(name),
        ast::ExprKind::Generator(g) => source(checker, g.generators().first()?.iter(), true),
        ast::ExprKind::Call(call) => {
            let consumes = match call.func().as_name_expr()?.id() {
                name @ ("sum" | "any" | "all") if checker.unshadowed_builtin(call.func(), name) => {
                    true
                }
                // Look inside print(sum(g)). Only the inner call consumes g.
                // The outer callee is still resolved and evaluated normally.
                "print" => false,
                _ => return None,
            };
            source(checker, call.arguments().args().first()?, consumes)
        }
        _ => None,
    }
}

struct Uses<'a, 'm> {
    candidates: HashMap<&'a str, (TextRange, TextRange)>,
    module: &'m crate::modules::SourceModule,
}

impl<'a> Uses<'a, '_> {
    fn collect(&mut self, checker: &Checker<'_>, body: ast::Suite<'a>) {
        for (index, stmt) in body.iter().enumerate() {
            let assign = match stmt.classify() {
                // Check each suite separately. Creation and consumption
                // must stay adjacent on the same path. A loop could
                // reacquire a suspended input and is not traversed.
                ast::StmtKind::If(branch) => {
                    self.collect(checker, branch.body());
                    for clause in branch.elif_else_clauses() {
                        self.collect(checker, clause.body());
                    }
                    continue;
                }
                ast::StmtKind::With(w) => {
                    self.collect(checker, w.body());
                    continue;
                }
                ast::StmtKind::Try(t) => {
                    self.collect(checker, t.body());
                    continue;
                }
                ast::StmtKind::Assign(a)
                    if !checker.module_scope && a.value().is_generator_expr() =>
                {
                    a
                }
                ast::StmtKind::Assign(a)
                    if !checker.classes.producer_items.is_empty()
                        && matches!(a.value().classify(), ast::ExprKind::Call(call)
                            if checker.generator_signature(checker.resolve(call.func())).is_some()) =>
                {
                    a
                }
                _ => continue,
            };
            let Some([ast::ExprKind::Name(name)]) = assign
                .targets()
                .as_array()
                .map(|nodes| nodes.map(|node| node.classify()))
            else {
                continue;
            };
            let source = |expr: ast::Expr<'a>, iterable| source(checker, expr, iterable);
            // Acquiring the generator remains at this assignment. Initializing
            // scalar counters in between cannot observe the private handle.
            let consumer = body.slice(index + 1..).iter().find(|stmt| {
                !matches!(stmt.classify(), ast::StmtKind::Assign(a)
                    if matches!(a.targets().as_array().map(|nodes|nodes.map(|node|node.classify())), Some([ast::ExprKind::Name(_)]))
                        && matches!(&a.value().classify(), ast::ExprKind::NumberLiteral(_)))
            });
            let reader = match consumer {
                items0
                    if let Some(ast::StmtKind::Assign(a)) = items0.map(|node| node.classify()) =>
                {
                    source(a.value(), false)
                }
                items0
                    if let Some(ast::StmtKind::Return(r)) = items0.map(|node| node.classify()) =>
                {
                    r.value().and_then(|v| source(v, false))
                }
                items0 if let Some(ast::StmtKind::Expr(e)) = items0.map(|node| node.classify()) => {
                    source(e.value(), false)
                }
                items0 if let Some(ast::StmtKind::For(f)) = items0.map(|node| node.classify()) => {
                    source(f.iter(), true)
                }
                _ => None,
            };
            if let Some(reader) = reader
                && reader.id() == name.id()
            {
                self.candidates
                    .insert(name.id(), (name.range(), reader.range()));
            }
        }
    }
}

impl<'ast> Visitor<'ast> for Uses<'_, '_> {
    fn visit_stmt(&mut self, stmt: ast::Stmt<'ast>) {
        // These can introduce bindings or captures without Name expressions.
        match stmt.classify() {
            ast::StmtKind::ClassDef(_)
            | ast::StmtKind::FunctionDef(_)
            | ast::StmtKind::Match(_)
            | ast::StmtKind::Global(_)
            | ast::StmtKind::Nonlocal(_)
            | ast::StmtKind::TypeAlias(_) => self.candidates.clear(),
            ast::StmtKind::Import(_) | ast::StmtKind::ImportFrom(_) => {
                // The loader has proved a single inert binding and
                // recorded its actual local name, including any alias.
                // Unknown initializers remain a barrier to elision.
                if let Some(bound) = self.module.static_import_target(stmt) {
                    self.candidates.remove(bound);
                } else {
                    self.candidates.clear();
                }
            }
            ast::StmtKind::Try(t) => {
                for handler in t.handlers() {
                    if let Some(name) = &handler.name() {
                        self.candidates.remove(name.as_str());
                    }
                }
            }
            _ => {}
        }
        if !self.candidates.is_empty() {
            walk_stmt(self, stmt.classify());
        }
    }

    fn visit_expr(&mut self, expr: ast::Expr<'ast>) {
        if let ast::ExprKind::Name(name) = expr.classify() {
            let id = name.id();
            if matches!(id, "locals" | "vars" | "eval" | "exec") {
                self.candidates.clear();
            } else if let Some(&(store, load)) = self.candidates.get(id)
                && expr.range() != store
                && expr.range() != load
            {
                self.candidates.remove(id);
            }
        } else if matches!(expr.classify(), ast::ExprKind::Attribute(a) if matches!(a.attr().as_str(), "_getframe" | "currentframe" | "f_locals"))
        {
            self.candidates.clear();
        } else {
            walk_expr(self, expr.classify());
        }
    }
}

impl Checker<'_> {
    pub(super) fn plan_named_generators(&mut self, body: ast::Suite<'_>) {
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
        target: ast::ExprName<'_>,
        value: ast::Expr<'_>,
        body: &mut Vec<Statement>,
    ) -> Result<bool, String> {
        let Some(&site) = self.named_generators.sites.get(&target.range()) else {
            return Ok(false);
        };
        let mut input = match value.classify() {
            ast::ExprKind::Generator(generator) => {
                self.generator_input(generator, None, None, None)?
            }
            ast::ExprKind::Call(call)
                if self
                    .generator_signature(self.resolve(call.func()))
                    .is_some() =>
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
