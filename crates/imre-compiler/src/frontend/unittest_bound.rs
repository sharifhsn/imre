//! A stored generic assertion retains its receiver. Its operand types and
//! keyword names are bound by the same code as an ordinary TestCase call.

use super::*;

impl Checker<'_> {
    pub(super) fn bound_unittest_assertion(
        &mut self,
        attr: ast::ExprAttribute<'_>,
        receiver: &Expr,
    ) -> Option<Expr> {
        let Type::Class(class) = receiver.ty else {
            return None;
        };
        let name = attr.attr().as_str();
        if !matches!(
            name,
            "assertListEqual" | "assertRaises" | "assertIs" | "assertIsNot"
        ) || !self.unittest_case(class)
        {
            return None;
        }
        // A user override was bound by normal method lookup before this point.
        let method = self.classes.methods[class].get(&format!("_bound_{name}"))?;
        self.calls.insert(method.id);
        Some(Expr {
            ty: method.returns,
            kind: ExprKind::Call(method.id, ir::CallArgs::positional(vec![receiver.clone()])),
        })
    }

    pub(super) fn stored_assertion_name(&self, ty: Type) -> Option<&'static str> {
        let Type::Class(class) = ty else { return None };
        let record = &self.classes.declarations.definitions[class];
        let module = &self.graph.modules[record.definition.module];
        if !module.bundled || module.name != "unittest" {
            return None;
        }
        match record.name.as_str() {
            "_BoundListEqual" => Some("assertListEqual"),
            "_BoundRaises" => Some("assertRaises"),
            "_BoundIs" => Some("assertIs"),
            "_BoundIsNot" => Some("assertIsNot"),
            _ => None,
        }
    }

    pub(super) fn invoke_bound_unittest(
        &mut self,
        call: ast::ExprCall<'_>,
        callable: &Expr,
    ) -> Result<Option<Expr>, String> {
        let (class, name) = match (callable.ty, self.stored_assertion_name(callable.ty)) {
            (Type::Class(class), Some(name)) => (class, name),
            _ => return Ok(None),
        };
        let record = &self.classes.declarations.definitions[class];
        let field = record
            .fields
            .iter()
            .position(|f| f.name == "_receiver")
            .ok_or_else(|| error(self.source, &call, "missing native assertion receiver"))?;
        let ty = self.classes.fields[class][field];
        let Type::Class(case) = ty else {
            return Err(error(
                self.source,
                &call,
                "invalid native assertion receiver",
            ));
        };
        let receiver = Expr {
            ty,
            kind: ExprKind::Field(Box::new(callable.clone()), field),
        };
        // The bound object already captured TestCase's implementation at lookup.
        // Re-dispatching on its base-typed receiver could select a later override.
        if matches!(name, "assertIs" | "assertIsNot") {
            return self
                .unittest_identity(call, &receiver, name == "assertIsNot")
                .map(Some);
        }
        let mut builder = ast::Builder::for_rewrite();
        let value = builder.copy_node(call.func());
        let member = syntax::member(&mut builder, call.range(), value, name);
        self.class_method_call(
            call,
            builder.finish_tree(member).root(),
            case,
            Some(receiver),
        )
        .map(Some)
    }
}
