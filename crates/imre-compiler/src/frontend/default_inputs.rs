//! Closed method inputs. Preserve the declared layout if any call can
//! supply the parameter, a method is saved, or reflection obscures uses.
//! Keep the declared receiver ABI and check the final argument binding.
use super::*;
use ruff_python_ast::visitor::{Visitor, walk_expr};

#[derive(Default)]
struct Uses<'a> {
    direct: HashMap<&'a str, Vec<(ModuleId, &'a ast::ExprCall)>>,
    escaped: HashSet<&'a str>,
    reflection: bool,
    module: ModuleId,
}

impl<'a> Visitor<'a> for Uses<'a> {
    fn visit_expr(&mut self, expression: &'a ast::Expr) {
        match expression {
            ast::Expr::Call(call) if let ast::Expr::Attribute(attr) = &*call.func => {
                self.direct
                    .entry(attr.attr.as_str())
                    .or_default()
                    .push((self.module, call));
                self.visit_expr(&attr.value);
                self.visit_arguments(&call.arguments);
                return;
            }
            ast::Expr::Attribute(attr) => {
                self.escaped.insert(attr.attr.as_str());
            }
            ast::Expr::Name(name) => {
                // Also cover unqualified references in the class body.
                self.escaped.insert(name.id.as_str());
                self.reflection |= matches!(
                    name.id.as_str(),
                    "getattr" | "vars" | "methodcaller" | "attrgetter"
                );
            }
            _ => {}
        }
        walk_expr(self, expression);
    }
}

impl<'a> Uses<'a> {
    fn collect(graph: &'a SourceGraph) -> Self {
        let mut uses = Self::default();
        for (module, unit) in graph.modules.iter().enumerate() {
            if unit.is_python_source() {
                uses.module = module;
                uses.visit_body(&unit.parsed.syntax().body);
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
        function: &ast::StmtFunctionDef,
        index: usize,
        parameter: &str,
    ) -> bool {
        if function.name.as_str().starts_with("__")
            || !function.body.iter().any(|s| {
                let ast::Stmt::If(branch) = s else {
                    return false;
                };
                branch
                    .test
                    .as_compare_expr()
                    .and_then(|test| narrowing::none_identity(test, true))
                    .is_some_and(|(expr, _)| {
                        expr.as_name_expr().is_some_and(|name| name.id == parameter)
                    })
            })
        {
            return false;
        }
        // Index once per program, only for a guarded optional default. An
        // unrelated method of the same name can prevent specialization.
        let uses = self;
        let name = function.name.as_str();
        if uses.reflection || uses.escaped.contains(name) {
            return false;
        }
        let Some(calls) = uses.direct.get(name) else {
            return false;
        };
        let keyword_only = matches!(
            ParameterKind::fixed(&function.parameters, index),
            ParameterKind::KeywordOnly
        );
        let mut observed = false;
        for &(unit, call) in calls {
            // A zero-argument super() in this body starts lookup *after*
            // the defining class. Do not count its explicit parent arguments.
            if unit == module
                && function.range().contains_range(call.range())
                && let Some(receiver) = call
                    .func
                    .as_attribute_expr()
                    .and_then(|attr| attr.value.as_call_expr())
                && graph.reads_builtin(unit, &receiver.func, "super")
                && receiver.arguments.args.is_empty()
                && receiver.arguments.keywords.is_empty()
            {
                continue;
            }
            if calls::has_unpacking(call)
                || (!keyword_only && call.arguments.args.len() >= index)
                || call
                    .arguments
                    .keywords
                    .iter()
                    .any(|kw| kw.arg.as_ref().is_some_and(|arg| arg == parameter))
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
    let uses = Uses::collect(info.graph);
    if uses.reflection {
        return absent;
    }
    for class in &info.declarations.definitions {
        for (index, method) in class.methods.iter().enumerate() {
            let function = &method.function;
            if class.method_kinds[index] != crate::classes::MethodKind::Class
                || method.name != function.name
            {
                continue;
            }
            let module = class.method_origins[index].module;
            for (position, arg) in function
                .parameters
                .iter_non_variadic_params()
                .enumerate()
                .skip(1)
            {
                if matches!(arg.default.as_deref(), Some(ast::Expr::NoneLiteral(_)))
                    && uses.always_omitted(
                        info.graph,
                        module,
                        function,
                        position,
                        arg.name().as_str(),
                    )
                {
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
            let class = graph.modules[module].parsed.syntax().body[0]
                .as_class_def_stmt()
                .unwrap();
            let function = class.body[0].as_function_def_stmt().unwrap();
            let uses = Uses::collect(&graph);
            assert_eq!(
                uses.always_omitted(&graph, module, function, 1, "x"),
                expected,
                "{tail}"
            );
        }
    }
}
