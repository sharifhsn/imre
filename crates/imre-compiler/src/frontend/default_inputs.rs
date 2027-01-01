//! Closed method inputs. Preserve the declared layout if any call can
//! supply the parameter, a method is saved, or reflection obscures uses.
//! Keep the declared receiver ABI and check the final argument binding.
use super::*;
use ruff_python_ast::visitor::{Visitor, walk_expr, walk_stmt};

struct Invocation<'a> {
    module: ModuleId,
    scope: Option<TextRange>,
    call: ast::ExprCall<'a>,
}

fn reflective(name: &str) -> bool {
    matches!(
        name,
        "getattr" | "vars" | "methodcaller" | "attrgetter" | "__getattribute__"
    )
}

#[derive(Default)]
struct Uses<'a> {
    candidates: HashSet<&'a str>,
    scope: Option<TextRange>,
    direct: HashMap<&'a str, Vec<Invocation<'a>>>,
    escaped: HashSet<&'a str>,
    reflection: bool,
    module: ModuleId,
}

impl<'a> Visitor<'a> for Uses<'a> {
    fn visit_stmt(&mut self, stmt: ast::Stmt<'a>) {
        if let ast::StmtKind::ImportFrom(import) = stmt.classify() {
            self.reflection |= import
                .names()
                .iter()
                .any(|name| reflective(name.name().as_str()));
        }
        let parent = self.scope;
        if matches!(
            stmt.classify(),
            ast::StmtKind::ClassDef(_) | ast::StmtKind::FunctionDef(_)
        ) {
            self.scope = Some(stmt.range());
        }
        walk_stmt(self, stmt.classify());
        self.scope = parent;
    }

    fn visit_expr(&mut self, expression: ast::Expr<'a>) {
        match expression.classify() {
            ast::ExprKind::Call(call)
                if let ast::ExprKind::Attribute(attr) = call.func().classify() =>
            {
                let name = attr.attr().as_str();
                self.reflection |= reflective(name);
                if self.candidates.contains(name) {
                    self.direct.entry(name).or_default().push(Invocation {
                        module: self.module,
                        scope: self.scope,
                        call,
                    });
                }
                self.visit_expr(attr.value());
                self.visit_arguments(call.arguments());
                return;
            }
            ast::ExprKind::Lambda(_) => {
                let parent = self.scope.replace(expression.range());
                walk_expr(self, expression.classify());
                self.scope = parent;
                return;
            }
            ast::ExprKind::Attribute(attr) => self.reference(attr.attr().as_str()),
            // Also cover unqualified references in the class body.
            ast::ExprKind::Name(name) => self.reference(name.id()),
            _ => {}
        }
        walk_expr(self, expression.classify());
    }
}

impl<'a> Uses<'a> {
    fn reference(&mut self, name: &'a str) {
        self.reflection |= reflective(name);
        if self.candidates.contains(name) {
            self.escaped.insert(name);
        }
    }

    fn collect(graph: &'a SourceGraph, candidates: HashSet<&'a str>) -> Self {
        let mut uses = Self {
            candidates,
            ..Self::default()
        };
        for (module, unit) in graph.modules.iter().enumerate() {
            if unit.is_python_source() {
                uses.module = module;
                uses.visit_body(unit.parsed.syntax().body());
                if uses.reflection {
                    break;
                }
            }
        }
        uses
    }
}

impl Uses<'_> {
    fn always_omitted(
        &self,
        graph: &SourceGraph,
        module: ModuleId,
        function: ast::StmtFunctionDef<'_>,
        index: usize,
        parameter: &str,
    ) -> bool {
        if function.name().as_str().starts_with("__")
            || !function.body().iter().any(|s| {
                let ast::StmtKind::If(branch) = s.classify() else {
                    return false;
                };
                branch
                    .test()
                    .as_compare_expr()
                    .and_then(|test| narrowing::none_identity(test, true))
                    .is_some_and(|(expr, _)| {
                        expr.as_name_expr()
                            .is_some_and(|name| name.id() == parameter)
                    })
            })
        {
            return false;
        }
        // Index once per program, only for a guarded optional default. An
        // unrelated method of the same name can prevent specialization.
        let uses = self;
        let name = function.name().as_str();
        if uses.reflection || uses.escaped.contains(name) {
            return false;
        }
        let Some(calls) = uses.direct.get(name) else {
            return false;
        };
        let keyword_only = matches!(
            ParameterKind::fixed(function.parameters(), index),
            ParameterKind::KeywordOnly
        );
        let mut observed = false;
        for &Invocation {
            module: unit,
            scope,
            call,
        } in calls
        {
            // A zero-argument super() in this body starts lookup *after*
            // the defining class. Do not count its explicit parent arguments.
            if unit == module
                && scope == Some(function.range())
                && call.start() >= function.body().first().unwrap().start()
                && let Some(receiver) = call
                    .func()
                    .as_attribute_expr()
                    .and_then(|attr| attr.value().as_call_expr())
                && graph.reads_builtin(unit, receiver.func(), "super")
                && receiver.arguments().args().is_empty()
                && receiver.arguments().keywords().is_empty()
            {
                continue;
            }
            if calls::has_unpacking(call)
                || (!keyword_only && call.arguments().args().len() >= index)
                || call
                    .arguments()
                    .keywords()
                    .iter()
                    .any(|kw| kw.arg().as_ref().is_some_and(|arg| arg == parameter))
            {
                return false;
            }
            observed = true;
        }
        observed
    }
}

pub(super) fn collect(info: &ClassInfo) -> HashSet<(ModuleId, TextRange)> {
    let mut absent = HashSet::new();
    // Keep call sites for optional class methods only. Most member accesses
    // in a large package can never supply one of these inputs.
    let mut candidates = HashSet::new();
    for class in &info.declarations.definitions {
        for (kind, method) in class.method_kinds.iter().zip(&class.methods) {
            if *kind == crate::classes::MethodKind::Class
                && method
                    .function
                    .node()
                    .parameters()
                    .iter_non_variadic()
                    .skip(1)
                    .any(|arg| {
                        matches!(
                            arg.default().map(|node| node.classify()),
                            Some(ast::ExprKind::NoneLiteral(_))
                        )
                    })
            {
                candidates.insert(method.name.as_str());
            }
        }
    }
    if candidates.is_empty() {
        return absent;
    }
    let uses = Uses::collect(info.graph, candidates);
    if uses.reflection {
        return absent;
    }
    for class in &info.declarations.definitions {
        for (index, method) in class.methods.iter().enumerate() {
            let function = &method.function;
            if class.method_kinds[index] != crate::classes::MethodKind::Class
                || method.name != function.node().name().as_str()
            {
                continue;
            }
            let module = class.method_origins[index].module;
            for (position, arg) in function
                .node()
                .parameters()
                .iter_non_variadic()
                .enumerate()
                .skip(1)
            {
                if matches!(
                    arg.default().map(|node| node.classify()),
                    Some(ast::ExprKind::NoneLiteral(_))
                ) && uses.always_omitted(
                    info.graph,
                    module,
                    function.node(),
                    position,
                    arg.name().as_str(),
                ) {
                    absent.insert((module, arg.name().range()));
                }
            }
        }
    }
    absent
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_closed_calls_can_prove_omission() {
        let prefix = "class C:\n    @classmethod\n    def choose(cls, x: int | None = None) -> int:\n        if x is None:\n            return 4\n        return x\nprint(C.choose())\n";
        for (tail, expected) in [
            ("", true),
            ("print(C.choose(8))", false),
            ("print(C.choose(x=7))", false),
            ("print(C.choose(*(8,)))", false),
            ("print(C.choose(**{'x': 7}))", false),
            ("saved = C.choose", false),
            ("saved = getattr(C, 'choose')", false),
        ] {
            let graph = SourceGraph::single_with_mode(&format!("{prefix}{tail}\n"), true).unwrap();
            let module = graph.entry;
            let class = graph.modules[module]
                .parsed
                .syntax()
                .body()
                .at(0)
                .as_class_def_stmt()
                .unwrap();
            let function = class.body().at(0).as_function_def_stmt().unwrap();
            let uses = Uses::collect(&graph, HashSet::from(["choose"]));
            assert_eq!(
                uses.always_omitted(&graph, module, function, 1, "x"),
                expected,
                "{tail}"
            );
        }
    }

    #[test]
    fn qualified_reflection_and_nested_super_are_observable() {
        let head = "class C:\n    @classmethod\n    def choose(cls, x: int | None = None) -> int:\n        if x is None:\n            return 4\n        return x\n";
        for (imports, definitions, use_site) in [
            (
                "import operator as op",
                "",
                "saved = op.attrgetter('choose')(C)",
            ),
            (
                "from operator import attrgetter as get",
                "",
                "saved = get('choose')(C)",
            ),
            (
                "",
                "class D(C):\n    @classmethod\n    def choose(cls):\n        return super().choose(8)",
                "print(D.choose())",
            ),
        ] {
            let source = format!("{imports}\n{head}{definitions}\nprint(C.choose())\n{use_site}\n");
            let graph = SourceGraph::single_with_mode(&source, true).unwrap();
            let module = graph.entry;
            let class = graph.modules[module]
                .parsed
                .syntax()
                .body()
                .iter()
                .find_map(|stmt| stmt.as_class_def_stmt())
                .unwrap();
            let function = class.body().at(0).as_function_def_stmt().unwrap();
            let uses = Uses::collect(&graph, HashSet::from(["choose"]));
            assert!(
                !uses.always_omitted(&graph, module, function, 1, "x"),
                "{source}"
            );
        }
    }
}
