//! Text copied from a Python function declaration when a wrapper is created.
use super::*;

pub(super) struct FunctionText {
    pub module: usize,
    pub name: String,
    pub doc: Option<String>,
}

impl Checker<'_> {
    /// Read the docstring emitted at the active Python optimization level.
    pub(super) fn function_text(
        &self,
        module: usize,
        definition: ast::StmtFunctionDef<'_>,
    ) -> FunctionText {
        let doc = if self.graph.python_optimization() < 2 {
            docstring(definition.body())
        } else {
            None
        };
        FunctionText {
            module,
            name: definition.name().to_string(),
            doc,
        }
    }

    /// Resolve the declaration of an unbound source function before a wrapper replaces its binding.
    pub(super) fn declared_function_text(&self, value: ast::Expr<'_>) -> Option<FunctionText> {
        if let Some(binding) = self.local_function_binding(value) {
            return Some(self.function_text(
                self.module,
                binding.target(self.source, &value).ok()?.definition.node(),
            ));
        }
        if let Some(Binding::Definition(id)) = self.resolve(value)
            && let ast::StmtKind::FunctionDef(def) = self.graph.modules[id.module]
                .parsed
                .syntax()
                .body()
                .at(id.statement)
                .classify()
        {
            return Some(self.function_text(id.module, def));
        }
        if let ast::ExprKind::Attribute(attribute) = value.classify()
            && let Some(class) = self.class_reference(attribute.value())
            && let Some(method) = self.classes.methods[class]
                .get(attribute.attr().as_str())?
                .method
        {
            let owner = &self.classes.declarations.definitions[method.class];
            return Some(
                self.function_text(owner.definition.module, owner.methods[method.index].node()),
            );
        }
        matches!(value.classify(), ast::ExprKind::Lambda(_)).then(|| FunctionText {
            module: self.module,
            name: "<lambda>".into(),
            doc: None,
        })
    }
}

/// A sole docstring still locates the function's implicit return.
pub(super) fn executable_body(body: ast::Suite<'_>, header_owns_doc: bool) -> ast::Suite<'_> {
    if header_owns_doc && body.len() > 1 {
        body.slice(1..)
    } else {
        body
    }
}

/// Return the normalized value of a namespace's leading string literal.
pub(crate) fn docstring(body: ast::Suite<'_>) -> Option<String> {
    Some(imre_ast::strings::clean_doc(
        docstring_literal(body)?.value().to_str(),
    ))
}

pub(crate) fn docstring_literal(body: ast::Suite<'_>) -> Option<ast::ExprStringLiteral<'_>> {
    let ast::StmtKind::Expr(stmt) = (body.first()?).classify() else {
        return None;
    };
    let ast::ExprKind::StringLiteral(text) = stmt.value().classify() else {
        return None;
    };
    Some(text)
}
