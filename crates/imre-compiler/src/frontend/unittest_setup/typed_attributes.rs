//! A bounded form of instance reflection for scalar data. Declared fields
//! keep their direct offsets. Only classes reached by checked operations
//! on extra names receive a trailing nullable, homogeneous dictionary.
use super::*;

impl ClassInfo<'_> {
    /// An inherited initializer may reach several concrete layouts. All
    /// applicable declarations and writes must agree on the same payload.
    /// A class with no declarations can inherit the proof from its leaves.
    fn attribute_payload(
        &self,
        base: usize,
        types: &Types,
        mut payload: Option<Type>,
    ) -> Option<Type> {
        for id in std::iter::once(base).chain(self.declarations.concrete_layouts(base)) {
            let class = &self.declarations.definitions[id];
            let slots = &self.setup_fields[id];
            let n = class.fields.len();
            if class.fixed_slots
                || types.is_value_struct(Type::Class(id))
                || class.dataclass.is_some()
                || class.attribute_delegate.is_some()
                || class.enum_members.is_some()
                || class.abc
                || class.mapping
                || class.forwarder.is_some()
                || !class.node().decorator_list().is_empty()
                || !class.static_bindings.is_empty()
                || class.concrete_methods.iter().any(|name| {
                    matches!(
                        name.as_str(),
                        "__getattr__" | "__getattribute__" | "__setattr__" | "__delattr__"
                    )
                })
                || self.fields[id].len() != 2 * n
                || slots.len() != n
            {
                return None;
            }
            if let Some(selected) = self.attribute_uses[id].get()
                && *payload.get_or_insert(selected.payload) != selected.payload
            {
                return None;
            }
            for (i, field) in class.fields.iter().enumerate() {
                let slot = slots.get(&field.name)?;
                if field.name.starts_with("__")
                    || !class.pending_slots.contains(&field.name)
                    || *payload.get_or_insert(slot.ty) != slot.ty
                    || slot.value != i
                    || slot.ready != Some(n + i)
                    || slot.shared.is_some()
                {
                    return None;
                }
            }
        }
        payload.filter(|ty| ty.is_attribute_payload())
    }

    fn use_attributes(&self, base: usize, payload: Type, write: Option<&Expr>) {
        for id in std::iter::once(base).chain(self.declarations.concrete_layouts(base)) {
            let slot = &self.attribute_uses[id];
            let extra_write = slot.get().is_some_and(|use_| use_.extra_write)
                || write.is_some_and(|key| {
                    let fields = &self.declarations.definitions[id].fields;
                    !matches!(&key.kind, ExprKind::Str(name)
                        if fields.iter().any(|field| field.name == *name))
                });
            slot.set(Some(AttributeUse {
                payload,
                extra_write,
            }));
        }
    }

    /// Append the private slot only after checking the entire program.
    /// No declaration scan or constructor shape determines eligibility.
    pub(in crate::frontend) fn finish_attribute_layouts(&mut self, types: &Types) {
        for (fields, selected) in self.fields.iter_mut().zip(&self.attribute_uses) {
            if let Some(AttributeUse {
                payload,
                extra_write: true,
            }) = selected.get()
            {
                fields.push(types.optional(types.dict(Type::Str, payload)));
            }
        }
    }
}

impl Checker<'_> {
    pub(in crate::frontend) fn typed_attribute_builtin(
        &mut self,
        op: &str,
        args: &[Expr],
        call: ast::ExprCall<'_>,
    ) -> Result<Option<Expr>, String> {
        let [receiver, key, rest @ ..] = args else {
            return Ok(None);
        };
        let Type::Class(id) = receiver.ty else {
            return Ok(None);
        };
        if !matches!(key.ty, Type::Str | Type::StrLiteral(_)) {
            return Ok(None);
        }
        let write = match (op, rest) {
            ("setattr", [value]) => Some(match value.ty {
                Type::StrLiteral(_) => Type::Str,
                Type::IntLiteral(_) => Type::Int,
                Type::BoolLiteral(_) => Type::Bool,
                ty => ty,
            }),
            ("getattr", [] | [_]) | ("hasattr" | "delattr", []) => None,
            _ => return Ok(None),
        };
        let Some(payload) = self.classes.attribute_payload(id, self.types, write) else {
            return Ok(None);
        };
        self.reject_builtin_keywords(call)?;
        let key = self.coerce(key.clone(), Type::Str, &call)?;
        if let ("setattr", [value]) = (op, rest) {
            let value = self.coerce(value.clone(), payload, &call)?;
            self.classes.use_attributes(id, payload, Some(&key));
            return Ok(Some(Expr {
                ty: Type::None,
                kind: ExprKind::Builtin(
                    Builtin::SetTypedAttribute,
                    vec![receiver.clone(), key, value],
                ),
            }));
        }
        if op == "delattr" {
            self.classes.use_attributes(id, payload, None);
            return Ok(Some(Expr {
                ty: Type::None,
                kind: ExprKind::Builtin(Builtin::DeleteTypedAttribute, vec![receiver.clone(), key]),
            }));
        }
        // A scalar result cannot stand for a bound method or type object.
        let ExprKind::Str(name) = &args[1].kind else {
            return Ok(None);
        };
        if name.starts_with("__")
            || self
                .classes
                .declarations
                .concrete_layouts(id)
                .any(|c| self.classes.methods[c].contains_key(name))
        {
            return Ok(None);
        }
        self.classes.use_attributes(id, payload, None);
        // Evaluate even an unused default before consulting the receiver.
        let mut scope = calls::ArgumentScope::default();
        let object = scope.hold(self, receiver.clone());
        let key = scope.hold(self, key);
        let fallback = rest.first().map(|v| scope.hold(self, v.clone()));
        let optional = self.types.optional(payload);
        let found = scope.hold(
            self,
            Expr {
                ty: optional,
                kind: ExprKind::Builtin(Builtin::FindTypedAttribute, vec![object, key]),
            },
        );
        let missing = Expr {
            ty: Type::Bool,
            kind: ExprKind::Builtin(Builtin::IsNone, vec![found.clone()]),
        };
        let value = Expr {
            ty: payload,
            kind: ExprKind::Unwrap(Box::new(found.clone())),
        };
        let result = if op == "hasattr" {
            Expr::not(missing)
        } else if let Some(default) = fallback {
            if default.ty == Type::None {
                found
            } else {
                let Some(result) =
                    self.attribute_default(Expr::not(missing), value, default, call)?
                else {
                    return Ok(None);
                };
                result
            }
        } else {
            scope.body.push(Statement::If(
                missing,
                vec![self.missing_setup_field(id, name)],
                vec![],
            ));
            value
        };
        Ok(Some(scope.finish(result)))
    }
}
