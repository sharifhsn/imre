//! Bind source decorators to their application result. The original function
//! keeps a separate signature and remains available to the native adapter.
use super::*;

impl SourceGraph {
    pub(super) fn bind_decorated_functions(&mut self) {
        let mut values = HashSet::new();
        for (module, source) in self.modules.iter().enumerate() {
            for (statement, item) in source.parsed.suite().iter().enumerate() {
                let ast::StmtKind::FunctionDef(f) = item.classify() else {
                    continue;
                };
                let id = DefinitionId { module, statement };
                if f.decorator_list().is_empty()
                    || f.is_async()
                    || f.type_params().is_some()
                    || !inert_defaults(f.parameters())
                    || source.bindings.get(f.name().as_str()) != Some(&Binding::Definition(id))
                    || f.decorator_list()
                        .iter()
                        .all(|d| self.identity_decorator(module, d))
                {
                    continue;
                }
                // Only direct references to plain source definitions. Builtin
                // decorators and descriptors have their own lowering rules.
                if f.decorator_list().iter().all(|d| {
                    let expr = d.expression();
                    let callee = expr.as_call_expr().map_or(expr, |c| c.func());
                    let Some(Binding::Definition(origin)) = self.resolve(module, callee) else { return false };
                    let target = &self.modules[origin.module];
                    (origin.module != module || origin.statement < statement)
                        && matches!(target.parsed.suite().at(origin.statement).classify(),
                            ast::StmtKind::FunctionDef(decorator) if !decorator.is_async()
                                && decorator.type_params().is_none()
                                && decorator.decorator_list().is_empty()
                                && target.bindings.get(decorator.name().as_str()) == Some(&Binding::Definition(origin)))
                }) {
                    values.insert(id);
                }
            }
        }
        if values.is_empty() {
            return;
        }
        // A stable from-import and a qualified module attribute must see
        // exactly the same object. No intermediate decoration is published.
        for source in &mut self.modules {
            for binding in source.bindings.values_mut() {
                if let Binding::Definition(id) = *binding
                    && values.contains(&id)
                {
                    *binding = Binding::Value(id);
                }
            }
        }
        self.decorated_functions = values;
        self.ordered_bindings = ordered_imports::Bindings::new(&self.modules);
    }
}
