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
fn source(expr: &ast::Expr, iterable: bool) -> Option<&ast::ExprName> {
    match expr {
        ast::Expr::Name(name) if iterable => Some(name),
        ast::Expr::Generator(g) => source(&g.generators.first()?.iter, true),
        ast::Expr::Call(call) => match call.func.as_name_expr()?.id.as_str() {
            "sum" | "any" | "all" => source(call.arguments.args.first()?, true),
            "print" => source(call.arguments.args.first()?, false),
            _ => None,
        },
        _ => None,
    }
}

#[derive(Default)]
struct Uses<'a>(HashMap<&'a str, (TextRange, TextRange)>);

impl<'a> Uses<'a> {
    fn collect(&mut self, body: &'a [ast::Stmt], checker: &Checker<'_>) {
        for (index, stmt) in body.iter().enumerate() {
            let assign = match stmt {
                ast::Stmt::With(w) => {
                    self.collect(&w.body, checker);
                    continue;
                }
                ast::Stmt::Try(t) => {
                    self.collect(&t.body, checker);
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
                self.0
                    .insert(name.id.as_str(), (name.range(), reader.range()));
            }
        }
    }
}

impl<'ast> Visitor<'ast> for Uses<'_> {
    fn visit_stmt(&mut self, stmt: &'ast ast::Stmt) {
        // These can introduce bindings or captures without Name expressions.
        match stmt {
            ast::Stmt::ClassDef(_)
            | ast::Stmt::FunctionDef(_)
            | ast::Stmt::Import(_)
            | ast::Stmt::ImportFrom(_)
            | ast::Stmt::Match(_)
            | ast::Stmt::Global(_)
            | ast::Stmt::Nonlocal(_)
            | ast::Stmt::TypeAlias(_) => self.0.clear(),
            ast::Stmt::Try(t) => {
                for ast::ExceptHandler::ExceptHandler(handler) in &t.handlers {
                    if let Some(name) = &handler.name {
                        self.0.remove(name.as_str());
                    }
                }
            }
            _ => {}
        }
        if !self.0.is_empty() {
            walk_stmt(self, stmt);
        }
    }

    fn visit_expr(&mut self, expr: &'ast ast::Expr) {
        if let ast::Expr::Name(name) = expr {
            let id = name.id.as_str();
            if matches!(id, "locals" | "vars" | "eval" | "exec") {
                self.0.clear();
            } else if let Some(&(store, load)) = self.0.get(id)
                && expr.range() != store
                && expr.range() != load
            {
                self.0.remove(id);
            }
        } else if matches!(expr, ast::Expr::Attribute(a) if matches!(a.attr.as_str(), "_getframe" | "currentframe" | "f_locals"))
        {
            self.0.clear();
        } else {
            walk_expr(self, expr);
        }
    }
}

impl Checker<'_> {
    pub(super) fn plan_named_generators(&mut self, body: &[ast::Stmt]) {
        let mut uses = Uses::default();
        uses.collect(body, self);
        if !uses.0.is_empty() {
            uses.visit_body(body);
            self.named_generators.sites = uses.0.into_values().collect();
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
                let Some(Iteration::Prepared(input)) = self.pipeline_input(value, None, None)?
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
