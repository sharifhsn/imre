//! Nonmutating dictionary access through Mapping[K, V]. Keep the same
//! dictionary alive when an alias changes it during argument evaluation.
use super::*;

/// A concrete layout can use the ordinary dictionary cursor. Never
/// expose this projection as a first-class value or assignment target.
pub(super) fn iteration_owner(view: Expr) -> Expr {
    if let Type::ReadOnlyMapping(id) = view.ty {
        Expr {
            ty: Type::Dict(id),
            kind: ExprKind::Builtin(Builtin::DictAsBase, vec![view]),
        }
    } else {
        view
    }
}

pub(super) fn item(view: Expr, key: Expr, field: Type) -> Expr {
    match view.ty {
        Type::ReadOnlyMapping(_) => Expr {
            ty: field,
            kind: ExprKind::Builtin(Builtin::DictGet, vec![iteration_owner(view), key]),
        },
        Type::ReadOnlyObjectMapping => Expr {
            ty: Type::ObjectValue,
            kind: ExprKind::Builtin(Builtin::MappingObjectGet, vec![view, key]),
        },
        _ => unreachable!("checked mapping view"),
    }
}

impl Checker<'_> {
    /// The table hashes an erased key only for a concrete, immutable
    /// scalar with no user equality callback. A preexisting object box
    /// does not by itself prove any of these properties.
    pub(super) fn check_boxed_mapping_key(
        &self,
        key: &Expr,
        site: &impl Ranged,
    ) -> Result<(), String> {
        if key.ty != Type::ObjectValue {
            return Ok(());
        }
        if let ExprKind::Builtin(Builtin::BoxValue, args) = &key.kind
            && let [source] = args.as_slice()
            && matches!(
                source.ty,
                Type::None
                    | Type::Bool
                    | Type::Int
                    | Type::Str
                    | Type::StrLiteral(_)
                    | Type::Bytes
                    | Type::Enum(_)
                    | Type::StrEnum(_)
            )
        {
            return Ok(());
        }
        Err(self.unsupported_builtin("hashing an unproved object key", site))
    }

    pub(super) fn can_view_mapping(&self, source: Type, (key, target): (Type, Type)) -> bool {
        let Some((stored, field)) = self
            .types
            .read_only_entries(source)
            .or_else(|| self.types.mapping(source))
        else {
            return false;
        };
        if stored != key
            || self.types.is_counter(source)
            || self.types.is_default_sequence_dict(source)
        {
            return false;
        }
        if target == field || self.record_upcast(field, target) {
            return true;
        }
        // The erased lookup reuses an existing ObjectValue box and otherwise
        // boxes one concrete word. Other object handles lack this descriptor.
        key == Type::Str
            && target == Type::ObjectValue
            && match field {
                Type::None
                | Type::Bool
                | Type::Int
                | Type::Str
                | Type::StrLiteral(_)
                | Type::Bytes => true,
                Type::Tuple(_) | Type::Class(_) => self.object_value_supported(field),
                _ => false,
            }
    }

    pub(super) fn read_only_get(
        &mut self,
        receiver: Expr,
        (index, field): (Type, Type),
        call: ast::ExprCall<'_>,
    ) -> Result<Expr, String> {
        if !call.arguments().keywords().is_empty()
            || !(1..=2).contains(&call.arguments().args().len())
        {
            return Err(error(
                self.source,
                &call,
                "Mapping.get expects a key and an optional positional default",
            ));
        }
        let mut scope = calls::ArgumentScope::default();
        let view = scope.hold(self, receiver);
        let key = self.expr_expected_if(call.arguments().args().at(0), index, |cx, ty| {
            index != Type::ObjectValue && (ty == Type::None || cx.types.payload(ty) == Some(index))
        })?;
        self.check_boxed_mapping_key(&key, &call.arguments().args().at(0))?;
        let key = scope.hold(self, key);

        // Python evaluates the default even on a hit. It can change which
        // entry we find, raise, or remove the last other owner of the table.
        let default = match call.arguments().args().get(1) {
            Some(value) => self.expr_expected(
                value,
                if field == Type::ObjectValue {
                    field
                } else {
                    self.types.optional(field)
                },
            )?,
            None if field == Type::ObjectValue => Expr::none().into_object_value(),
            None => Expr::absent(self.types.optional(field)),
        };
        let default = assignments::unpromoted(default);
        let default = scope.hold(self, default);
        scope.clear.reverse();
        let result = if default.ty == field {
            field
        } else {
            self.types.optional(field)
        };
        let miss = self.coerce(default, result, &call)?;
        if key.ty == Type::None {
            return Ok(scope.finish(miss));
        }
        let mut present = None;
        let key = if key.ty == index {
            key
        } else {
            present = Some(Expr::not(Expr {
                ty: Type::Bool,
                kind: ExprKind::Builtin(Builtin::IsNone, vec![key.clone()]),
            }));
            Expr {
                ty: index,
                kind: ExprKind::Unwrap(Box::new(key)),
            }
        };
        let mut found = Expr {
            ty: Type::Bool,
            kind: ExprKind::Builtin(Builtin::DictContains, vec![key.clone(), view.clone()]),
        };
        if let Some(guard) = present {
            found = Expr {
                ty: Type::Bool,
                kind: ExprKind::Conditional(
                    Box::new(guard),
                    Box::new(found),
                    Box::new(Expr::boolean(false)),
                ),
            };
        }
        let hit = self.coerce(item(view, key, field), result, &call)?;
        Ok(scope.finish(Expr {
            ty: result,
            kind: ExprKind::Conditional(Box::new(found), Box::new(hit), Box::new(miss)),
        }))
    }
}
