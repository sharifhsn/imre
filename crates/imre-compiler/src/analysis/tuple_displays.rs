//! Prove fixed display widths before ty can materialize an exponentially wide tuple.

use std::collections::HashMap;

use ruff_python_ast::visitor::source_order::{self, SourceOrderVisitor};
use ruff_python_ast::visitor::{Visitor, walk_expr, walk_stmt};
use ruff_python_ast::{self as ast, Expr, ExprContext, Stmt};
use ruff_text_size::{Ranged, TextSize};

const MAX_FIELDS: usize = 256;
type Widths = HashMap<TextSize, usize>;

/// A fresh list or tuple has as many fields as its literal. An unfiltered
/// comprehension over such a literal produces exactly one item per input.
fn fresh_width(expr: Expr<'_>) -> Option<usize> {
    let elements = match expr.classify() {
        ruff_python_ast::ExprKind::List(seq) => &seq.elts(),
        ruff_python_ast::ExprKind::Tuple(seq) => &seq.elts(),
        ruff_python_ast::ExprKind::ListComp(comp) => {
            let [clause] = comp.generators().as_array()?;
            if clause.is_async()
                || !clause.ifs().is_empty()
                || !matches!(
                    clause.iter().classify(),
                    ruff_python_ast::ExprKind::List(_) | ruff_python_ast::ExprKind::Tuple(_)
                )
            {
                return None;
            }
            return fresh_width(clause.iter());
        }
        _ => return None,
    };
    (!elements
        .iter()
        .any(|e| matches!(e.classify(), ruff_python_ast::ExprKind::Starred(_))))
    .then_some(elements.len())
}

/// Recognize an explicitly fixed tuple parameter; the frontend independently
/// checks the concrete operand layout against this bound.
fn parameter_width(annotation: Expr<'_>) -> Option<usize> {
    let ruff_python_ast::ExprKind::Subscript(sub) = annotation.classify() else {
        return None;
    };
    if !matches!(sub.value().classify(), ruff_python_ast::ExprKind::Name(n) if n.id() == "tuple") {
        return None;
    }
    let fields = imre_ast::ExpressionSequence::subscript(sub.slice());
    fields
        .iter()
        .all(|e| {
            !matches!(
                e.classify(),
                ruff_python_ast::ExprKind::EllipsisLiteral(_)
                    | ruff_python_ast::ExprKind::Starred(_)
            )
        })
        .then_some(fields.len())
}

struct Binding {
    declaration: TextSize,
    width: usize,
    spreads: Vec<TextSize>,
}

struct Uses<'a> {
    bindings: HashMap<&'a str, Binding>,
    nested: bool,
}

impl<'a> SourceOrderVisitor<'a> for Uses<'a> {
    fn visit_alias(&mut self, alias: ast::Alias<'a>) {
        if alias.asname().is_none() {
            self.bindings
                .remove(alias.name().as_str().split('.').next().unwrap());
        }
        source_order::walk_alias(self, alias);
    }

    fn visit_stmt(&mut self, stmt: Stmt<'a>) {
        let previous = self.nested;
        self.nested |= matches!(
            stmt.classify(),
            ruff_python_ast::StmtKind::FunctionDef(_) | ruff_python_ast::StmtKind::ClassDef(_)
        );
        source_order::walk_stmt(self, stmt.classify());
        self.nested = previous;
    }

    fn visit_identifier(&mut self, id: ast::Identifier<'a>) {
        // Includes handler targets, captures, global/nonlocal declarations,
        // nested definitions and imports that can replace a binding.
        self.bindings.remove(id.as_str());
    }

    fn visit_expr(&mut self, expr: Expr<'a>) {
        match expr.classify() {
            ruff_python_ast::ExprKind::Tuple(tuple)
                if tuple.ctx() == ExprContext::Load && !self.nested =>
            {
                for field in tuple.elts() {
                    if let ruff_python_ast::ExprKind::Starred(star) = field.classify()
                        && let ruff_python_ast::ExprKind::Name(name) = star.value().classify()
                        && let Some(binding) = self.bindings.get_mut(name.id())
                        && binding.declaration < name.start()
                    {
                        binding.spreads.push(star.start());
                    } else {
                        self.visit_expr(field);
                    }
                }
            }
            ruff_python_ast::ExprKind::Name(name) => {
                if self
                    .bindings
                    .get(name.id())
                    .is_some_and(|b| b.declaration != name.start())
                {
                    // An ordinary read can publish a mutable list; a store or
                    // deletion invalidates the width even for an immutable tuple.
                    self.bindings.remove(name.id());
                }
            }
            _ => source_order::walk_expr(self, expr.classify()),
        }
    }
}

/// Only accept a local that is freshly bound at function entry or by an
/// unconditional assignment and whose every other use is a tuple spread.
fn local_widths(function: ast::StmtFunctionDef<'_>, widths: &mut Widths) {
    let mut bindings = HashMap::new();
    for param in function.parameters().iter_non_variadic() {
        let param = &param;
        if let Some(width) = param.annotation().and_then(parameter_width) {
            bindings.insert(
                param.name().as_str(),
                Binding {
                    declaration: param.name().start(),
                    width,
                    spreads: Vec::new(),
                },
            );
        }
    }
    for stmt in function.body() {
        let Some((target, value)) = imre_ast::single_assignment(stmt) else {
            continue;
        };
        if let ruff_python_ast::ExprKind::Name(name) = target.classify()
            && let Some(width) = fresh_width(value)
        {
            bindings.insert(
                name.id(),
                Binding {
                    declaration: name.start(),
                    width,
                    spreads: Vec::new(),
                },
            );
        }
    }
    if bindings.is_empty() {
        return;
    }
    let mut uses = Uses {
        bindings,
        nested: false,
    };
    uses.visit_body(function.body());
    for binding in uses.bindings.into_values() {
        widths.extend(
            binding
                .spreads
                .into_iter()
                .map(|site| (site, binding.width)),
        );
    }
}

/// Keep type inference from expanding recursively repeated fixed tuples. A list,
/// even one initialized from a literal, has no fixed arity in ty.
fn excessive_inferred_width<'a>(
    body: ruff_python_ast::Suite<'a>,
    parameters: Option<ast::Parameters<'a>>,
) -> Option<ast::ExprStarred<'a>> {
    type Bindings<'a> = HashMap<&'a str, usize>;

    #[derive(Default)]
    struct Inferred<'a> {
        locals: Bindings<'a>,
        class_parent: Option<Bindings<'a>>,
        too_wide: Option<ast::ExprStarred<'a>>,
    }

    impl<'a> Inferred<'a> {
        // A nested class, lambda or comprehension bypasses the current class dictionary.
        fn enclosing(&self) -> Bindings<'a> {
            self.class_parent.as_ref().unwrap_or(&self.locals).clone()
        }

        fn scoped(&mut self, locals: Bindings<'a>, visit: impl FnOnce(&mut Self)) {
            let mut child = Self {
                locals,
                ..Self::default()
            };
            visit(&mut child);
            self.too_wide = self.too_wide.or(child.too_wide);
        }

        fn width(&mut self, expr: Expr<'a>) -> Option<usize> {
            match expr.classify() {
                ruff_python_ast::ExprKind::Name(n) => self.locals.get(n.id()).copied(),
                ruff_python_ast::ExprKind::Tuple(tuple) => {
                    let mut total = tuple
                        .elts()
                        .iter()
                        .filter(|e| !matches!(e.classify(), ruff_python_ast::ExprKind::Starred(_)))
                        .count();
                    for item in tuple.elts() {
                        if let ruff_python_ast::ExprKind::Starred(star) = item.classify() {
                            total = total.saturating_add(self.width(star.value())?);
                            if total > MAX_FIELDS {
                                self.too_wide = Some(star);
                                return None;
                            }
                        }
                    }
                    Some(total)
                }
                _ => None,
            }
        }
    }
    impl<'a> Visitor<'a> for Inferred<'a> {
        fn visit_stmt(&mut self, stmt: Stmt<'a>) {
            if self.too_wide.is_some()
                || matches!(stmt.classify(), ruff_python_ast::StmtKind::FunctionDef(_))
            {
                return;
            }
            if let ruff_python_ast::StmtKind::ClassDef(class) = stmt.classify() {
                if class.type_params().is_none() {
                    // An ordinary class evaluates its decorators and bases in the enclosing scope.
                    for decorator in class.decorator_list() {
                        self.visit_decorator(decorator);
                    }
                    if let Some(arguments) = &class.arguments() {
                        self.visit_arguments(*arguments);
                    }
                }
                self.scoped(self.enclosing(), |nested| {
                    for param in class.type_params().iter().flat_map(|params| params.iter()) {
                        nested.locals.remove(param.name().as_str());
                    }
                    nested.class_parent = Some(nested.locals.clone());
                    nested.visit_body(class.body());
                });
                return;
            }
            if matches!(stmt.classify(), ruff_python_ast::StmtKind::TypeAlias(_)) {
                // A lazy alias can observe a later binding, even in its defining class.
                self.scoped(Bindings::new(), |deferred| {
                    walk_stmt(deferred, stmt.classify())
                });
                return;
            }
            walk_stmt(self, stmt.classify());
            let Some((target, value)) = imre_ast::single_assignment(stmt) else {
                return;
            };
            let Some(name) = target.as_name_expr() else {
                return;
            };
            if let Some(width) = self.width(value) {
                self.locals.insert(name.id(), width);
            } else {
                self.locals.remove(name.id());
            }
        }

        fn visit_expr(&mut self, expr: Expr<'a>) {
            if self.too_wide.is_some() {
                return;
            }
            if let ruff_python_ast::ExprKind::Lambda(lambda) = expr.classify() {
                if let Some(params) = &lambda.parameters() {
                    self.visit_parameters(*params);
                }
                self.scoped(self.enclosing(), |nested| {
                    if let Some(params) = &lambda.parameters() {
                        for param in params.iter() {
                            nested.locals.remove(param.name().as_str());
                        }
                    }
                    nested.visit_expr(lambda.body());
                });
            } else if let Some(plan) = imre_ast::comprehension::Plan::from_expr(expr) {
                self.visit_expr(plan.outer);
                self.scoped(self.enclosing(), |nested| {
                    for target in plan.target_names() {
                        nested.locals.remove(target.as_str());
                    }
                    plan.visit_body(|expr| nested.visit_expr(expr));
                });
            } else {
                if matches!(expr.classify(), ruff_python_ast::ExprKind::Tuple(t) if t.elts().iter().any(|e| matches!(e.classify(), ruff_python_ast::ExprKind::Starred(_))))
                {
                    self.width(expr);
                }
                walk_expr(self, expr.classify());
            }
        }

        fn visit_annotation(&mut self, expr: Expr<'a>) {
            self.scoped(Bindings::new(), |deferred| deferred.visit_expr(expr));
        }

        fn visit_body(&mut self, body: ruff_python_ast::Suite<'a>) {
            // Keep the widest fixed tuple from either path through a compound statement.
            let entry = self.locals.clone();
            for stmt in body {
                self.visit_stmt(stmt);
            }
            for (name, width) in entry {
                let current = self.locals.entry(name).or_default();
                *current = (*current).max(width);
            }
        }
    }
    let mut inferred = Inferred {
        locals: parameters
            .into_iter()
            .flat_map(ast::Parameters::iter_non_variadic)
            .filter_map(|p| {
                let p = &p;
                Some((p.name().as_str(), parameter_width(p.annotation()?)?))
            })
            .collect(),
        ..Inferred::default()
    };
    for stmt in body {
        inferred.visit_stmt(stmt);
    }
    inferred.too_wide
}

#[derive(Default)]
struct Displays<'a> {
    widths: Widths,
    executable_body: bool,
    error: Option<(ast::ExprStarred<'a>, &'static str)>,
}

impl<'a> Visitor<'a> for Displays<'a> {
    fn visit_stmt(&mut self, stmt: Stmt<'a>) {
        let previous = self.executable_body;
        if let ruff_python_ast::StmtKind::FunctionDef(function) = stmt.classify() {
            local_widths(function, &mut self.widths);
            self.executable_body = false;
            if let Some(star) =
                excessive_inferred_width(function.body(), Some(function.parameters()))
            {
                self.error = Some((
                    star,
                    "starred elements in tuple displays exceed 256 inferred fields",
                ));
                return;
            }
        } else if let ruff_python_ast::StmtKind::ClassDef(class) = stmt.classify() {
            // Generic class bases have a separate type parameter scope.
            self.executable_body &= class.type_params().is_none();
        }
        walk_stmt(self, stmt.classify());
        self.executable_body = previous;
    }

    fn visit_annotation(&mut self, annotation: Expr<'a>) {
        // A deferred annotation executes in its own function, including its tuple displays.
        let previous = std::mem::replace(&mut self.executable_body, true);
        self.visit_expr(annotation);
        self.executable_body = previous;
    }

    fn visit_body(&mut self, body: ruff_python_ast::Suite<'a>) {
        let previous = std::mem::replace(&mut self.executable_body, true);
        ruff_python_ast::visitor::walk_body(self, body);
        self.executable_body = previous;
    }

    fn visit_expr(&mut self, expr: Expr<'a>) {
        if self.error.is_some() {
            return;
        }
        if let ruff_python_ast::ExprKind::Tuple(tuple) = expr.classify()
            && tuple.ctx() == ExprContext::Load
        {
            let mut total = tuple
                .elts()
                .iter()
                .filter(|e| !matches!(e.classify(), ruff_python_ast::ExprKind::Starred(_)))
                .count();
            for element in tuple.elts() {
                if let ruff_python_ast::ExprKind::Starred(star) = element.classify() {
                    if !self.executable_body {
                        self.error = Some((
                            star,
                            "starred elements in tuple displays require a module, class or function body",
                        ));
                        return;
                    }
                    let width = fresh_width(star.value())
                        .or_else(|| self.widths.get(&star.start()).copied());
                    let Some(width) = width else {
                        // Unknown widths do not become native fields or demand a type
                        // while importing. A reachable display consumes the actual iterable.
                        continue;
                    };
                    total = total.saturating_add(width);
                    if total > MAX_FIELDS {
                        self.error =
                            Some((star, "starred elements in tuple displays exceed 256 fields"));
                        return;
                    }
                    self.widths.insert(star.start(), width);
                }
            }
        }
        walk_expr(self, expr.classify());
    }
}

/// Record only proved fixed widths. Other reachable spreads consume their inputs at run time.
pub(super) fn check(
    body: ruff_python_ast::Suite<'_>,
) -> Result<Widths, (ast::ExprStarred<'_>, &'static str)> {
    if !ast::helpers::any_over_body(body, |e| {
        matches!(e.classify(), ruff_python_ast::ExprKind::Tuple(t) if t.ctx() == ExprContext::Load
        && t.elts().iter().any(|e| matches!(e.classify(), ruff_python_ast::ExprKind::Starred(_))))
    }) {
        return Ok(Widths::new());
    }
    if let Some(star) = excessive_inferred_width(body, None) {
        return Err((
            star,
            "starred elements in tuple displays exceed 256 inferred fields",
        ));
    }
    let mut displays = Displays::default();
    displays.visit_body(body);
    displays.error.map_or(Ok(displays.widths), Err)
}

#[cfg(test)]
mod tests {
    #[test]
    fn check_class_base_spreads_in_the_enclosing_scope() {
        fn check(source: &str) -> Result<(), &'static str> {
            let module = ruff_python_parser::parse_module(source).unwrap();
            super::check(module.syntax().body())
                .map(|_| ())
                .map_err(|(_, reason)| reason)
        }

        check("def make(parts):\n    class Child(Base[*parts, int]): pass\n").unwrap();
        check("def f(*args: *tuple[int, *Ts]): pass\n").unwrap();
        assert!(check("def f(x=(*Ts,)): pass\n").is_err());
        let fixed = "0,".repeat(150);
        let oversized = format!("parts = ({fixed})\nclass Child(Base[*parts, *parts]): pass\n");
        assert!(check(&oversized).unwrap_err().contains("inferred fields"));
        check("class Child:\n    fields = (*[1],)\n").unwrap();

        let class_body =
            format!("parts = ({fixed})\nclass Child:\n    fields = (*parts, *parts)\n");
        assert!(check(&class_body).unwrap_err().contains("inferred fields"));
        for child in [
            "class Inner: field = (*parts, *parts)",
            "field = next(((*parts, *parts) for _ in (0,)))",
            "field = (lambda: (*parts, *parts))()",
        ] {
            for (outer, local, allowed) in
                [("1,", fixed.as_str(), true), (fixed.as_str(), "1,", false)]
            {
                let src =
                    format!("parts = ({outer})\nclass C:\n    parts = ({local})\n    {child}\n");
                assert_eq!(check(&src).is_ok(), allowed, "{child}");
            }
        }
        check(&format!(
            "parts = ({fixed})\nclass C[*parts]: field = (*parts, *parts)"
        ))
        .unwrap();
        check(&format!(
            "parts = ({fixed})\ntype Alias[*parts] = (*parts, *parts)"
        ))
        .unwrap();
        check(&format!(
            "class C:\n    parts = ({fixed})\n    type Row = (*parts,*parts)\nC.parts = (1,)"
        ))
        .unwrap();
        let lazy_literal = format!("type Row = (*({fixed}), *({fixed}))");
        assert!(check(&lazy_literal).unwrap_err().contains("fields"));
    }

    #[test]
    fn bound_fixed_tuple_doubling_inside_an_if_without_bounding_mutable_inputs() {
        let mut source = String::from(
            "def f(x: tuple[int], cond: bool) -> None:\n    if cond:\n        a0 = x\n",
        );
        for i in 1..=12 {
            source.push_str(&format!("        a{i} = (*a{}, *a{})\n", i - 1, i - 1));
        }
        let parsed = ruff_python_parser::parse_module(&source).unwrap();
        assert!(
            super::check(parsed.syntax().body())
                .unwrap_err()
                .1
                .contains("inferred fields")
        );

        let source = format!(
            "def f() -> None:\n    xs = [{}]\n    xs.pop()\n    packed = (*xs, *xs)\n",
            "1,".repeat(200)
        );
        let parsed = ruff_python_parser::parse_module(&source).unwrap();
        let widths = super::check(parsed.syntax().body()).unwrap();
        assert!(widths.is_empty(), "a mutated list has no fixed width");
    }

    #[test]
    fn mutable_or_variable_width_sources_do_not_acquire_a_fixed_tuple_layout() {
        for body in [
            "ys = xs\n    ys.append(3)",
            "xs.append(3)",
            "if cond:\n        xs = []",
            "def change() -> None:\n        xs.pop()\n    change()",
            "xs = [x for x in [1, 2] if cond]",
        ] {
            let source = format!(
                "def f(cond: bool) -> int:\n    xs = [1, 2]\n    {body}\n    y = (*xs,)\n    return len(y)\n"
            );
            let parsed = ruff_python_parser::parse_module(&source).unwrap();
            let widths = super::check(parsed.syntax().body()).unwrap();
            let star = ruff_text_size::TextSize::try_from(source.rfind("*xs").unwrap()).unwrap();
            assert!(
                !widths.contains_key(&star),
                "mutable source was assigned a fixed layout: {source}"
            );
        }
    }
}
