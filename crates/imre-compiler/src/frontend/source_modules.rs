//! Linked source modules share an identity by import name. Only the script
//! entry is known to exist in sys.modules throughout initialization.

use super::*;

pub(super) fn entry_key(expr: ast::Expr<'_>) -> Option<ast::Expr<'_>> {
    let item = expr.as_subscript_expr()?;
    let name = item.slice().as_string_literal_expr()?.value().to_str();
    (name == "__main__" && item.ctx() == ast::ExprContext::Load).then_some(item.value())
}

impl Checker<'_> {
    pub(super) fn source_module_value(
        &self,
        id: ModuleId,
        site: ast::Expr<'_>,
    ) -> Result<Expr, String> {
        let source = &self.graph.modules[id];
        if source.is_namespace() {
            return Err(self.unsupported_builtin("a namespace package value", &site));
        }
        if id == self.graph.entry && self.graph.virtual_command {
            return Err(self.unsupported_builtin("a command module without a file", &site));
        }
        // The registry retains immutable metadata. A Python rebinding must
        // never turn into a stale cached value, including through an alias.
        for name in ["__file__", "__package__"] {
            if source.bindings.contains_key(name)
                || !self.graph.session.import_precedes_stores(
                    id,
                    name,
                    source.parsed.syntax().end(),
                    &source.type_guards,
                )
            {
                return Err(self.unsupported_builtin("a module with rebound metadata", &site));
            }
        }
        let name = if id == self.graph.entry {
            "__main__"
        } else {
            source.name.as_str()
        };
        let ty = self.types.optional(Type::Str);
        let package = match self.graph.module_package(id) {
            Some(s) => Expr {
                ty,
                kind: ExprKind::Present(Box::new(unpacking::string(s))),
            },
            None => Expr::absent(ty),
        };
        Ok(Expr {
            ty: Type::SourceModule,
            kind: ExprKind::Builtin(
                Builtin::SourceModule,
                vec![
                    unpacking::string(name),
                    unpacking::string(self.graph.module_filename(id).to_string_lossy()),
                    package,
                ],
            ),
        })
    }

    /// Source module values keep their real global slots. Select among
    /// fixed scalar exports only after evaluating the receiver, selector
    /// and any default in order. Never materialize a module dictionary or
    /// guess the type of an unobserved name.
    pub(super) fn source_getattr(
        &mut self,
        args: &[Expr],
        call: ast::ExprCall<'_>,
        field_names: Option<Type>,
    ) -> Result<Option<Expr>, String> {
        let [receiver, key, rest @ ..] = args else {
            return Ok(None);
        };
        if receiver.ty != Type::SourceModule
            || rest.len() > 1
            || !call.arguments().keywords().is_empty()
            || !matches!(key.ty, Type::Str | Type::StrLiteral(_))
        {
            return Ok(None);
        }
        let owner = &call.arguments().args().at(0);
        let Some(Binding::Module(id)) = self.resolve(*owner) else {
            return Ok(None);
        };
        let source = &self.graph.modules[id];
        if !self.has_static_namespace_root(*owner) || !source.is_python_source() {
            return Ok(None);
        }
        let names = match &key.kind {
            ExprKind::Str(name) => vec![name.clone()],
            _ => {
                let Some(names) = field_names.and_then(|domain| self.types.literal_strings(domain))
                else {
                    return Ok(None);
                };
                names.to_vec()
            }
        };
        if names.is_empty() || names.len() > 128 {
            return Ok(None);
        }
        let mut choices = Vec::with_capacity(names.len());
        let mut result = None;
        for name in names {
            let Some(&Binding::Value(definition)) = source.bindings.get(&name) else {
                return Ok(None);
            };
            if definition.module != id
                || source.rebound_values.contains(&definition.statement)
                || name.starts_with("__")
            {
                return Ok(None);
            }
            let value = self.read_module_value(definition, None, &call)?;
            if !matches!(
                value.ty,
                Type::Int | Type::Float | Type::Bool | Type::Bytes | Type::Str
            ) || result.is_some_and(|ty| ty != value.ty)
            {
                return Ok(None);
            }
            result = Some(value.ty);
            choices.push((name, value));
        }
        let mut scope = calls::ArgumentScope::default();
        scope.hold(self, receiver.clone());
        let key = self.coerce(key.clone(), Type::Str, &call)?;
        let key = scope.hold(self, key);
        if let [default] = rest {
            scope.hold(self, default.clone());
        }
        let (_, mut selected) = choices.pop().unwrap();
        for (name, value) in choices.into_iter().rev() {
            let test = pipelines::compare(Compare::Equal, key.clone(), unpacking::string(name));
            selected = Expr {
                ty: value.ty,
                kind: ExprKind::Conditional(Box::new(test), Box::new(value), Box::new(selected)),
            };
        }
        Ok(Some(scope.finish(selected)))
    }

    /// A getattr default is evaluated even when the attribute is present.
    /// Retain all operands in order. The accessor reads only the first.
    pub(super) fn source_metadata(&self, name: &str, args: Vec<Expr>) -> Option<Expr> {
        let (ty, op) = match name {
            "__name__" | "__file__" => (
                Type::Str,
                Builtin::SourceModuleAttribute {
                    filename: name == "__file__",
                },
            ),
            "__package__" => (self.types.optional(Type::Str), Builtin::SourceModulePackage),
            _ => return None,
        };
        Some(Expr {
            ty,
            kind: ExprKind::Builtin(op, args),
        })
    }
}
