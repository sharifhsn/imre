//! Bind str.expandtabs and convert its tab width through Python's index protocol.

use super::*;

pub(super) fn type_error_after(ty: Type, mut values: Vec<Expr>, message: String) -> Expr {
    values.push(Expr {
        ty: Type::Exception,
        kind: ExprKind::Exception {
            kind: exception_kind("TypeError").unwrap(),
            message: Some(Box::new(unpacking::string(message))),
        },
    });
    Expr {
        ty,
        kind: ExprKind::Builtin(Builtin::RaiseException, values),
    }
}

impl Checker<'_> {
    pub(super) fn expandtabs(
        &mut self,
        receiver: Expr,
        call: ast::ExprCall<'_>,
    ) -> Result<Expr, String> {
        calls::reject_unpacking(call, self.source)?;
        let args = &call.arguments();
        let count = args.args().len() + args.keywords().len();
        if count != 0 {
            self.graph.checked_overload(self.module, call.range());
        }
        let flag = match (args.args(), args.keywords()) {
            (items0, items1)
                if let Some([]) = items0.as_array()
                    && let Some([]) = items1.as_array() =>
            {
                Expr::integer(8)
            }
            (items0, items1)
                if let Some([arg]) = items0.as_array()
                    && let Some([]) = items1.as_array() =>
            {
                let value = self.expr(arg)?;
                self.index_word(value, arg, false)?
            }
            (items0, items1)
                if let Some([]) = items0.as_array()
                    && let Some([kw]) = items1.as_array()
                    && kw.arg().as_deref() == Some("tabsize") =>
            {
                let value = self.expr(kw.value())?;
                self.index_word(value, kw.value(), false)?
            }
            _ => {
                // Signature errors precede conversion, after all source operands ran.
                let mut values = vec![receiver];
                for node in args.args() {
                    values.push(self.expr(node)?);
                }
                for kw in args.keywords() {
                    values.push(self.expr(kw.value())?);
                }
                let message = if count > 1 {
                    let qualifier = if args.args().is_empty() {
                        "keyword "
                    } else {
                        ""
                    };
                    format!("expandtabs() takes at most 1 {qualifier}argument ({count} given)")
                } else {
                    format!(
                        "expandtabs() got an unexpected keyword argument '{}'",
                        args.keywords().at(0).arg().as_deref().unwrap()
                    )
                };
                return Ok(type_error_after(Type::Str, values, message));
            }
        };
        Ok(Expr {
            ty: Type::Str,
            kind: ExprKind::Builtin(
                Builtin::Text(ir::TextOperation::ExpandTabs),
                vec![receiver, flag],
            ),
        })
    }

    /// Convert an integer or a concrete __index__ result exactly once. Python
    /// does not recursively index objects returned by the method.
    pub(super) fn index_word(
        &mut self,
        value: Expr,
        at: ast::Expr<'_>,
        returned: bool,
    ) -> Result<Expr, String> {
        if value.ty == Type::Int || !returned && matches!(value.ty, Type::IntEnum(_)) {
            return Ok(Self::enum_integer(value));
        }
        if value.ty == Type::Bool {
            if returned {
                return Err(error(
                    self.source,
                    &at,
                    "__index__ returning bool requires Python's deprecation warning",
                ));
            }
            return Ok(Expr {
                ty: Type::Int,
                kind: ExprKind::Builtin(Builtin::Int(None), vec![value]),
            });
        }
        if let Some(index) = self.map_protocol_arms(&value, &at, "index", |checker, arm| {
            checker.index_word(arm, at, returned)
        })? {
            return Ok(index);
        }
        if !returned && let Type::Class(id) = value.ty {
            if self.classes.has_concrete_subclasses(id) {
                return self.dispatch_record(id, value, &at, |checker, class, receiver| {
                    checker.exact_index(class, receiver, at)
                });
            }
            return self.exact_index(id, value, at);
        }
        self.index_type_error(value, at, returned)
    }

    pub(super) fn exact_index(
        &mut self,
        id: usize,
        receiver: Expr,
        at: ast::Expr<'_>,
    ) -> Result<Expr, String> {
        self.require_protocol(id, "__index__", &at)?;
        let Some(method) = self.classes.methods[id].get("__index__") else {
            return self.index_type_error(receiver, at, false);
        };
        self.calls.insert(method.id);
        let result = Expr {
            ty: method.returns,
            kind: ExprKind::Call(method.id, ir::CallArgs::positional(vec![receiver])),
        };
        self.index_word(result, at, true)
    }

    fn index_type_error(
        &self,
        value: Expr,
        at: ast::Expr<'_>,
        returned: bool,
    ) -> Result<Expr, String> {
        let record = self
            .types
            .namedtuple_definition(value.ty)
            .and_then(|id| self.types.namedtuple(id));
        let name = match value.ty {
            Type::None => "NoneType",
            Type::Float => "float",
            Type::Str | Type::StrLiteral(_) => "str",
            Type::Bytes => "bytes",
            Type::ListInt | Type::List(_) => "list",
            Type::Dict(_) if self.types.is_counter(value.ty) => "Counter",
            Type::Dict(_) if self.types.is_default_sequence_dict(value.ty) => {
                "collections.defaultdict"
            }
            Type::Dict(_) => "dict",
            Type::Set(_) => "set",
            Type::Tuple(_) if !self.types.is_partial_frame(value.ty) => {
                record.as_ref().map_or("tuple", |r| r.name.as_str())
            }
            Type::PlainObject => "object",
            Type::Class(id) | Type::IntEnum(id) | Type::StrEnum(id) | Type::Enum(id) => {
                self.classes.declarations.definitions[id].name.as_str()
            }
            _ => {
                return Err(error(
                    self.source,
                    &at,
                    "integer indexing requires a concrete supported type",
                ));
            }
        };
        let message = if returned {
            format!("__index__ returned non-int (type {name})")
        } else {
            format!("'{name}' object cannot be interpreted as an integer")
        };
        Ok(type_error_after(Type::Int, vec![value], message))
    }
}
