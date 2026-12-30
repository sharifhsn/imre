//! A closed, nonescaping wrapper can call its captured module functions
//! directly when no caller supplies an overriding argument.
use super::*;
use ruff_python_ast::visitor::transformer::{self, Transformer};
use ruff_python_ast::visitor::{Visitor, walk_expr};

struct Uses<'a> {
    wrapper: &'a str,
    arity: usize,
    callbacks: &'a HashMap<String, ast::Expr>,
    targets: &'a HashSet<&'a str>,
    body: TextRange,
    allowed: HashSet<TextRange>,
    invoked: HashSet<String>,
    mapped: bool,
    called: bool,
}

impl<'a> Visitor<'a> for Uses<'_> {
    fn visit_expr(&mut self, expr: &'a ast::Expr) {
        if let ast::Expr::Call(call) = expr
            && let ast::Expr::Name(func) = call.func.as_ref()
        {
            let name = func.id.as_str();
            if !self.body.contains_range(call.range()) && self.targets.contains(name) {
                self.allowed.insert(func.range());
            }
            if self.body.contains_range(call.range()) && self.callbacks.contains_key(name) {
                self.allowed.insert(func.range());
                self.invoked.insert(name.to_owned());
            }
            if call.arguments.keywords.is_empty() && !calls::has_unpacking(call) {
                if name == self.wrapper && call.arguments.args.len() == self.arity {
                    self.allowed.insert(func.range());
                    self.called = true;
                } else if self.arity == 1
                    && name == "map"
                    && let [ast::Expr::Name(first), _] = call.arguments.args.as_ref()
                    && first.id.as_str() == self.wrapper
                {
                    self.allowed.extend([func.range(), first.range()]);
                    self.mapped = true;
                    self.called = true;
                }
            }
        }
        walk_expr(self, expr);
    }
}

struct Replace(HashMap<String, ast::Expr>);
impl Transformer for Replace {
    fn visit_expr(&self, expr: &mut ast::Expr) {
        if let ast::Expr::Call(call) = expr
            && let ast::Expr::Name(func) = call.func.as_ref()
            && let Some(callee) = self.0.get(func.id.as_str())
        {
            *call.func = callee.clone();
        }
        transformer::walk_expr(self, expr);
    }
}

pub(super) fn prepare(
    graph: &SourceGraph,
    owner: DefinitionId,
    function: &mut Cow<'_, ast::StmtFunctionDef>,
) {
    let params = &function.parameters;
    let Some(required) = params.args.iter().position(|p| p.default.is_some()) else {
        return;
    };
    let module = owner.module;
    let unit = &graph.modules[module];
    if module != graph.entry
        || !unit.is_program_source()
        || !function.decorator_list.is_empty()
        || params.vararg.is_some()
        || params.kwarg.is_some()
        || !params.posonlyargs.is_empty()
        || !params.kwonlyargs.is_empty()
        || function.is_async
        || function.type_params.is_some()
        || !matches!(function.body.last(), Some(ast::Stmt::Return(_)))
        || !function
            .body
            .iter()
            .all(|s| matches!(s, ast::Stmt::Assign(_) | ast::Stmt::Return(_)))
        || !matches!(
            function.as_ref().parameters.args[required]
                .default
                .as_deref(),
            Some(ast::Expr::Name(_))
        )
        || unit.bindings.get(function.name.as_str()) != Some(&Binding::Definition(owner))
        || graph
            .modules
            .iter()
            .filter(|m| m.is_program_source())
            .count()
            != 1
        || !unit.source.is_ascii()
    {
        return;
    }
    let mut callbacks = HashMap::new();
    let mut targets = HashSet::new();
    let mut allowed = HashSet::from([function.name.range()]);
    for param in &params.args[required..] {
        let Some(value @ ast::Expr::Name(name)) = param.default.as_deref() else {
            return;
        };
        let Some(Binding::Definition(id)) = graph.resolve(module, value) else {
            return;
        };
        if id.module != module || id.statement >= owner.statement || param.annotation().is_some() {
            return;
        }
        let ast::Stmt::FunctionDef(target) = &unit.parsed.syntax().body[id.statement] else {
            return;
        };
        if !target.decorator_list.is_empty()
            || target.is_async
            || target.name.as_str() != name.id.as_str()
            || unit.bindings.get(name.id.as_str()) != Some(&Binding::Definition(id))
            || params
                .args
                .iter()
                .any(|p| p.name().as_str() == name.id.as_str())
        {
            return;
        }
        targets.insert(name.id.as_str());
        callbacks.insert(param.name().to_string(), value.clone());
        allowed.extend([param.name().range(), value.range(), target.name.range()]);
    }
    let mut uses = Uses {
        wrapper: function.name.as_str(),
        arity: required,
        callbacks: &callbacks,
        targets: &targets,
        body: function.range(),
        allowed,
        invoked: HashSet::new(),
        called: false,
        mapped: false,
    };
    uses.visit_body(&unit.parsed.syntax().body);
    if !uses.called || uses.invoked.len() != callbacks.len() {
        return;
    }
    // Check every token, including bindings not represented by Name nodes
    // (arguments, imports and pattern captures). A second name use, escape,
    // dynamic lookup or source-level shadow must leave the signature intact.
    for token in graph.session.tokens(&unit.parsed).iter() {
        let range = token.range();
        if uses.allowed.contains(&range) {
            continue;
        }
        let word = &unit.source[usize::from(range.start())..usize::from(range.end())];
        if word == uses.wrapper
            || targets.contains(word)
            || uses.mapped && word == "map"
            || matches!(
                word,
                "globals"
                    | "locals"
                    | "eval"
                    | "exec"
                    | "getattr"
                    | "vars"
                    | "__dict__"
                    | "__defaults__"
                    | "__kwdefaults__"
            )
            || function.range().contains_range(range)
                && (callbacks.contains_key(word) || matches!(word, "lambda" | "for" | "yield"))
        {
            return;
        }
    }
    let f = function.to_mut();
    f.parameters.args.truncate(required);
    Replace(callbacks).visit_body(&mut f.body);
}

#[cfg(test)]
mod tests {
    use crate::{CompileOptions, compile};

    #[test]
    fn specialize_a_default_only_in_a_closed_call_graph() {
        let setup = "def twice(n: int) -> int:\n    return n * 2\ndef dec(n: int) -> int:\n    return n - 1\ndef apply(n: int, fn=twice) -> int:\n    return fn(n)\n";
        let valid = format!("{setup}print(apply(8))\nprint(sum(map(apply, [1, 6])))\n");
        compile(&valid, &CompileOptions::default()).unwrap();
        for tail in [
            "print(apply(2, dec))",
            "print(apply(2, fn=dec))",
            "print(apply(*(2, dec)))",
            "stored = apply\nprint(stored(2, dec))",
            "twice = dec\nprint(apply(8))",
            "def map(f, rows):\n    return [f(7, dec)]\nprint(sum(map(apply, [1])))",
        ] {
            let source = format!("{setup}{tail}\n");
            assert!(
                compile(&source, &CompileOptions::default()).is_err(),
                "{source}"
            );
        }
    }
}
