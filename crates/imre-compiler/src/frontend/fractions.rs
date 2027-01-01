//! Bind public Fraction constructors to their exact scalar conversion.
use super::*;

impl Checker<'_> {
    pub(super) fn fraction_class(&self, class: usize) -> bool {
        let decl = &self.classes.declarations.definitions[class];
        self.graph.modules[decl.definition.module].is_bundled(crate::modules::FRACTION_CLASS)
    }

    pub(super) fn fraction_constructor(
        &mut self,
        call: ast::ExprCall<'_>,
        class: usize,
    ) -> Result<Expr, String> {
        let (numerator, denominator) = match (call.arguments().args(), call.arguments().keywords())
        {
            (items0, items1)
                if let Some([]) = items0.as_array()
                    && let Some([]) = items1.as_array() =>
            {
                (None, None)
            }
            (items0, items1)
                if let Some([n]) = items0.as_array()
                    && let Some([]) = items1.as_array() =>
            {
                (Some(n), None)
            }
            (items0, items1)
                if let Some([n, d]) = items0.as_array()
                    && let Some([]) = items1.as_array() =>
            {
                (Some(n), Some(d))
            }
            (items0, items1)
                if let Some([]) = items0.as_array()
                    && let Some([n]) = items1.as_array()
                    && n.arg().as_deref() == Some("numerator") =>
            {
                (Some(n.value()), None)
            }
            (items0, items1)
                if let Some([]) = items0.as_array()
                    && let Some([d]) = items1.as_array()
                    && d.arg().as_deref() == Some("denominator") =>
            {
                (None, Some(d.value()))
            }
            (items0, items1)
                if let Some([n]) = items0.as_array()
                    && let Some([d]) = items1.as_array()
                    && d.arg().as_deref() == Some("denominator") =>
            {
                (Some(n), Some(d.value()))
            }
            (items0, items1)
                if let Some([]) = items0.as_array()
                    && let Some([n, d]) = items1.as_array()
                    && n.arg().as_deref() == Some("numerator")
                    && d.arg().as_deref() == Some("denominator") =>
            {
                (Some(n.value()), Some(d.value()))
            }
            _ => return Err(self.unsupported_builtin("Fraction constructor", &call)),
        };
        let int = |n: i64| Expr {
            ty: Type::Int,
            kind: ExprKind::Int(n.to_string()),
        };
        let n = if let Some(n) = numerator {
            self.expr(n)?
        } else {
            int(0)
        };
        let d = if let Some(d) = denominator {
            Some(self.expr(d)?)
        } else {
            None
        };
        let integer = |expr: Expr| {
            if expr.ty == Type::Bool {
                Expr {
                    ty: Type::Int,
                    kind: ExprKind::Builtin(Builtin::Int(None), vec![expr]),
                }
            } else {
                expr
            }
        };
        let (helper, args) = match (n.ty, d) {
            (Type::Int | Type::Bool, None) => {
                let initializer = self.classes.methods[class]["__init__"].id;
                self.calls.insert(initializer);
                return Ok(Expr {
                    ty: Type::Class(class),
                    kind: ExprKind::Construct {
                        initializer,
                        args: ir::CallArgs::positional(vec![integer(n), int(1)]),
                    },
                });
            }
            (Type::Int | Type::Bool, Some(d)) if matches!(d.ty, Type::Int | Type::Bool) => {
                ("_normalized", vec![integer(n), integer(d)])
            }
            (Type::Str, None) => ("_from_text", vec![n]),
            (Type::Class(id), None) if id == class => ("_copy", vec![n]),
            _ => return Err(self.unsupported_builtin("Fraction numeric protocol", &call)),
        };
        let module = self.classes.declarations.definitions[class]
            .definition
            .module;
        let Binding::Definition(def) = self.graph.modules[module].bindings[helper] else {
            unreachable!()
        };
        let Some(signature) = self.functions.get(&def) else {
            return Err(self.unsupported_builtin("Fraction conversion", &call));
        };
        let id = signature.id;
        self.calls.insert(id);
        Ok(Expr {
            ty: Type::Class(class),
            kind: ExprKind::Call(id, ir::CallArgs::positional(args)),
        })
    }
}
