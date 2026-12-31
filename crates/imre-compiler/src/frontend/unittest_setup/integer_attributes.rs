//! Typed reflection for records whose constructor fills annotated integer
//! attributes from names supplied at run time. Existing attributes retain
//! their normal direct field access and ordinary AttributeError checks.
use super::*;

/// Describe only constructor-populated integer layouts. A stored integer,
/// even a heap-sized one, has no outgoing edges into the record graph.
/// The last slot is initially null. Names outside the declared schema are
/// the only stores that materialize a str -> int dictionary there.
pub(in crate::frontend) fn integer_attribute_layouts(
    graph: &SourceGraph,
    types: &Types,
    classes: &Classes,
    slots: &Slots,
    fields: &mut [Vec<Type>],
) -> HashSet<usize> {
    let mut result = HashSet::new();
    for (id, class) in classes.definitions.iter().enumerate() {
        let Some(init) = class.initializer else {
            continue;
        };
        let n = class.fields.len();
        if class.fixed_slots
            || types.is_value_struct(Type::Class(id))
            || class.dataclass.is_some()
            || class.attribute_delegate.is_some()
            || class.enum_members.is_some()
            || class.abc
            || class.mapping
            || class.forwarder.is_some()
            || !class.node.decorator_list.is_empty()
            || !class.static_bindings.is_empty()
            || class.concrete_methods.iter().any(|name| {
                matches!(
                    name.as_str(),
                    "__getattr__" | "__getattribute__" | "__setattr__" | "__delattr__"
                )
            })
            || fields[id].len() != 2 * n
            || slots[id].len() != n
            || !class.fields.iter().enumerate().all(|(i, field)| {
                !field.name.starts_with("__")
                    && class.pending_slots.contains(&field.name)
                    && slots[id].get(&field.name).is_some_and(|slot| {
                        slot.ty == Type::Int
                            && slot.value == i
                            && slot.ready == Some(n + i)
                            && slot.shared.is_none()
                    })
            })
        {
            continue;
        }
        let constructor = &class.methods[init];
        let Some(receiver) = constructor.parameters.iter_non_variadic_params().next() else {
            continue;
        };
        let module = class.method_origins[init].module;
        if ast::helpers::any_over_body(&constructor.body, |expr| {
            matches!(expr, ast::Expr::Call(call)
                if graph.reads_builtin(module, &call.func, "setattr")
                    && matches!(call.arguments.args.as_ref(), [ast::Expr::Name(owner), key, _]
                        if owner.id.as_str() == receiver.name().as_str() && !key.is_string_literal_expr()))
        }) {
            fields[id].push(types.optional(types.dict(Type::Str, Type::Int)));
            result.insert(id);
        }
    }
    result
}

impl Checker<'_> {
    pub(in crate::frontend) fn integer_attribute_builtin(
        &mut self,
        op: &str,
        args: &[Expr],
        call: &ast::ExprCall,
    ) -> Result<Option<Expr>, String> {
        let [receiver, key, rest @ ..] = args else {
            return Ok(None);
        };
        let Type::Class(id) = receiver.ty else {
            return Ok(None);
        };
        let eligible = &self.classes.integer_attributes;
        if !eligible.contains(&id)
            || !matches!(key.ty, Type::Str | Type::StrLiteral(_))
            || !self
                .classes
                .declarations
                .concrete_layouts(id)
                .all(|layout| eligible.contains(&layout))
        {
            return Ok(None);
        }
        self.reject_builtin_keywords(call)?;
        let key = self.coerce(key.clone(), Type::Str, call)?;
        if let ("setattr", [value]) = (op, rest) {
            let value = self.coerce(value.clone(), Type::Int, call)?;
            return Ok(Some(Expr {
                ty: Type::None,
                kind: ExprKind::Builtin(
                    Builtin::SetIntAttribute,
                    vec![receiver.clone(), key, value],
                ),
            }));
        }
        // For reads the name must rule out a descriptor or class member.
        // Integer data is not a representation for methods or type objects.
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
        if op == "delattr" && rest.is_empty() {
            return Ok(Some(Expr {
                ty: Type::None,
                kind: ExprKind::Builtin(Builtin::DeleteIntAttribute, vec![receiver.clone(), key]),
            }));
        }
        if !matches!((op, rest), ("getattr", [] | [_]) | ("hasattr", [])) {
            return Ok(None);
        }
        // Evaluate even an unused default before consulting the receiver.
        let mut scope = calls::ArgumentScope::default();
        let object = scope.hold(self, receiver.clone());
        let key = scope.hold(self, key);
        let fallback = rest.first().map(|v| scope.hold(self, v.clone()));
        let optional = self.types.optional(Type::Int);
        let found = scope.hold(
            self,
            Expr {
                ty: optional,
                kind: ExprKind::Builtin(Builtin::FindIntAttribute, vec![object, key]),
            },
        );
        let missing = Expr {
            ty: Type::Bool,
            kind: ExprKind::Builtin(Builtin::IsNone, vec![found.clone()]),
        };
        let value = Expr {
            ty: Type::Int,
            kind: ExprKind::Unwrap(Box::new(found.clone())),
        };
        let result = if op == "hasattr" {
            Expr::not(missing)
        } else if let Some(default) = fallback {
            if default.ty == Type::None {
                found
            } else {
                let default = self.coerce(default, Type::Int, call)?;
                Expr {
                    ty: Type::Int,
                    kind: ExprKind::Conditional(
                        Box::new(missing),
                        Box::new(default),
                        Box::new(value),
                    ),
                }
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
