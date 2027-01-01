//! Bind a concrete text wrapper and its binary-buffer ownership operations.

mod delegates;

use super::calls::parameter;
use super::*;
use crate::ir::FileQuery;

/// A factory whose every return constructs the same text wrapper can
/// expose that precise record. Keeping the outer owner preserves overrides,
/// identity and the detach finalizer when a caller retains the result.
pub(super) fn factory_result(
    function: ast::StmtFunctionDef<'_>,
    graph: &SourceGraph,
    module: ModuleId,
    classes: &Classes,
) -> Option<Type> {
    let mut result = None;
    for ret in crate::analysis::explicit_returns(function) {
        let call = ret.value()?.as_call_expr()?;
        let Binding::Definition(owner) = graph.resolve(module, call.func())? else {
            return None;
        };
        let &class = classes.ids.get(&owner)?;
        if !classes.definitions[class].text_wrapper()
            || graph
                .session
                .operand_types(module)
                .class_literal_declaration(call.func())
                != Some(owner)
            || result.is_some_and(|seen| seen != class)
        {
            return None;
        }
        result = Some(class);
    }
    result.map(Type::Class)
}

/// Both ordinary calls and a forwarding subclass use the same optional
/// parameters. The defaults have no effects and no mutable identity.
pub(super) fn parameters(types: &Types) -> [Parameter; 6] {
    let string = types.optional(Type::Str);
    let none = Expr::absent(string);
    [
        parameter("buffer", Type::BinaryIO, None),
        parameter("encoding", string, Some(none.clone())),
        parameter("errors", string, Some(none.clone())),
        parameter("newline", string, Some(none)),
        parameter("line_buffering", Type::Bool, Some(Expr::boolean(false))),
        parameter("write_through", Type::Bool, Some(Expr::boolean(false))),
    ]
}

impl Checker<'_> {
    pub(super) fn text_wrapper(
        &mut self,
        call: ast::ExprCall<'_>,
        detach_on_drop: bool,
    ) -> Result<Expr, String> {
        if let Some(wrapper) = self.delegated_wrapper(call, detach_on_drop)? {
            return Ok(wrapper);
        }
        let params = parameters(self.types);
        let mut args = self.arguments(call, &params, None)?;
        args.order.push(args.values.len());
        args.values.push(Expr::boolean(detach_on_drop));
        Ok(self.ordered_builtin(Builtin::TextWrapper, Type::TextWrapper, args))
    }

    /// The base supplies this member only if there is no Python lookup
    /// hook, slot, method or class binding that can change the result.
    pub(super) fn inherited_stream_member(&self, id: usize, name: &str) -> bool {
        let class = &self.classes.declarations.definitions[id];
        class.text_wrapper()
            && class.attribute_delegate.is_none()
            && !class.concrete_methods.contains("__getattribute__")
            && !class.concrete_methods.contains("__getattr__")
            && !class.concrete_methods.contains(name)
            && !class.static_bindings.contains_key(name)
            && !class.fields.iter().any(|field| field.name == name)
    }

    /// Sealed native streams have no user-writable attribute dictionary.
    /// Only fold public names shared by all supported classes or absent
    /// from every class. Descriptors, private names, and class-specific
    /// members require a real lookup. A proxy is never a sealed handle.
    pub(super) fn stream_hasattr(&self, receiver: &Expr, key: &Expr) -> Option<Expr> {
        let ExprKind::Str(name) = &key.kind else {
            return None;
        };
        if !self.types.is_line_stream(receiver.ty)
            && !self
                .types
                .stream_records(receiver.ty)
                .is_some_and(|ids| ids.iter().all(|&id| self.inherited_stream_member(id, name)))
        {
            return None;
        }
        let present = match name.as_str() {
            "close" | "fileno" | "flush" | "isatty" | "read" | "readable" | "readline"
            | "readlines" | "seek" | "seekable" | "tell" | "truncate" | "writable" | "write"
            | "writelines" => true,
            "closed" | "buffer" | "detach" | "encoding" | "errors" | "line_buffering"
            | "newlines" | "reconfigure" | "write_through" | "getbuffer" | "getvalue" | "read1"
            | "readall" | "readinto" | "readinto1" | "peek" | "raw" | "closefd" | "name"
            | "mode" | "fileobj" | "mtime" | "myfileobj" | "rewind" | "MAX_N" | "MAX_SEEK_READ"
            | "MIN_READ_SIZE" => return None,
            _ if name.starts_with('_') => return None,
            _ => false,
        };
        Some(self.evaluated_receiver(Some(receiver.clone()), Expr::boolean(present)))
    }

    /// IO[Any] holds a tagged owner. Unwrap only the live handle after
    /// evaluating its producer, including a call with visible side effects.
    pub(super) fn stream_class_text(&mut self, receiver: Expr, module: bool) -> Expr {
        let metadata = |value| Expr {
            ty: Type::Str,
            kind: ExprKind::Builtin(Builtin::FileClassText { module }, vec![value]),
        };
        if self.types.is_stream_handle(receiver.ty) {
            return metadata(receiver);
        }
        debug_assert!(self.types.is_io_union(receiver.ty));
        let mut scope = calls::ArgumentScope::default();
        let held = scope.hold(self, receiver);
        let (test, text, binary) = self.protocol_members(&held, Type::TextIO, Type::BinaryIO);
        scope.finish(Expr {
            ty: Type::Str,
            kind: ExprKind::Conditional(
                Box::new(test),
                Box::new(metadata(text)),
                Box::new(metadata(binary)),
            ),
        })
    }

    /// Read a shared field from a guarded set of records. The name is
    /// common, but its offset and type belong to each individual layout.
    /// A nested proxy is still a record on the next loop iteration.
    fn guarded_stream_field(
        &mut self,
        receiver: &Expr,
        attribute: ast::ExprAttribute<'_>,
    ) -> Result<Option<Expr>, String> {
        let Some(members) = self.types.members(receiver.ty) else {
            return Ok(None);
        };
        let Some(ids) = members
            .iter()
            .map(|ty| match ty {
                Type::Class(id) => Some(*id),
                _ => None,
            })
            .collect::<Option<Vec<_>>>()
        else {
            return Ok(None);
        };
        let mut fields = Vec::new();
        for &id in &ids {
            let Some((field, _)) = self.declared_field(id, attribute.attr().as_str()) else {
                return Ok(None);
            };
            let ty = self.read_field_type(id, field)?;
            fields.push((id, field, ty));
        }
        let types: Vec<_> = fields.iter().map(|&(_, _, ty)| ty).collect();
        let target = self.types.declared_union(&types).or_else(|| {
            types
                .iter()
                .all(|&ty| {
                    self.types.is_line_stream(ty)
                        || matches!(ty, Type::Class(id) if ids.contains(&id))
                })
                .then(|| self.types.record_stream(ids))
                .flatten()
        });
        let Some(target) = target else {
            return Ok(None);
        };
        let mut scope = calls::ArgumentScope::default();
        let held = scope.hold(self, receiver.clone());
        let mut selected = None;
        for (id, field, ty) in fields {
            let (test, record, _) = self.protocol_members(&held, Type::Class(id), receiver.ty);
            let value = self.loaded_field(attribute, record, field, ty);
            let value = self.coerce(value, target, &attribute)?;
            selected = Some(match selected {
                None => value,
                Some(other) => Expr {
                    ty: target,
                    kind: ExprKind::Conditional(Box::new(test), Box::new(value), Box::new(other)),
                },
            });
        }
        Ok(selected.map(|value| scope.finish(value)))
    }

    /// Resolve one member on a tagged stream. A proxy may override close()
    /// to publish output and keep its own closed flag. Inspect the exact
    /// record descriptor before accessing any slot. The fallthrough arm
    /// contains only native stream handles after all records were excluded.
    pub(super) fn select_stream_member(
        &mut self,
        receiver: Expr,
        attribute: ast::ExprAttribute<'_>,
        call: Option<ast::ExprCall<'_>>,
    ) -> Result<std::ops::ControlFlow<Expr, Expr>, String> {
        use std::ops::ControlFlow::{Break, Continue};
        let name = attribute.attr().as_str();
        if call.is_none()
            && let Some(value) = self.guarded_stream_field(&receiver, attribute)?
        {
            return Ok(Break(value));
        }
        if !crate::classes::stream_member(name) {
            return Ok(Continue(receiver));
        }
        let Some(records) = self.types.stream_records(receiver.ty) else {
            return Ok(Continue(self.stream_receiver(receiver, attribute)?));
        };
        let overridden = records.iter().any(|&id| {
            let class = &self.classes.declarations.definitions[id];
            class.concrete_methods.contains(name)
                || class.static_bindings.contains_key(name)
                || class.fields.iter().any(|field| field.name == name)
        });
        let mut scope = calls::ArgumentScope::default();
        let held = scope.hold(self, receiver);
        let io = self.types.io_union();
        let fallback = Expr {
            ty: io,
            kind: ExprKind::Builtin(Builtin::UnionProject, vec![held.clone()]),
        };
        let native = |checker: &mut Self, stream: Expr| -> Result<Expr, String> {
            if !overridden {
                return Ok(stream);
            }
            let field = matches!(name, "closed" | "encoding" | "errors");
            if field == call.is_none()
                && call.is_none_or(|c| c.arguments().is_empty())
                && let Some(result) = checker.io_operation(stream, name, None)
            {
                return Ok(result);
            }
            Err(error(
                checker.source,
                &attribute,
                "narrow the stream before calling an overridden member with arguments",
            ))
        };
        let mut selected = native(self, fallback)?;
        for class in records {
            let (test, record, _) = self.protocol_members(&held, Type::Class(class), io);
            let view = self.stream_receiver(record, attribute)?;
            let result = if view.ty == Type::Class(class) {
                if !overridden {
                    return Err(error(
                        self.source,
                        &attribute,
                        "expected a concrete stream delegate",
                    ));
                }
                if let Some(call) = call {
                    self.class_method_call(call, attribute, class, Some(view))?
                } else if let Some((field, _)) = self.declared_field(class, name) {
                    let ty = self.read_field_type(class, field)?;
                    self.loaded_field(attribute, view, field, ty)
                } else {
                    return Err(error(
                        self.source,
                        &attribute,
                        "expected a stored stream attribute",
                    ));
                }
            } else {
                let base = self.coerce(view, io, &attribute)?;
                native(self, base)?
            };
            let result = self.coerce(result, selected.ty, &attribute)?;
            selected = Expr {
                ty: selected.ty,
                kind: ExprKind::Conditional(Box::new(test), Box::new(result), Box::new(selected)),
            };
        }
        let value = scope.finish(selected);
        Ok(if overridden {
            Break(value)
        } else {
            Continue(value)
        })
    }

    /// Python-defined members have priority. A stream base supplies inherited
    /// operations, while a checked __getattr__ runs only for a missing member.
    fn stream_receiver(
        &mut self,
        receiver: Expr,
        attribute: ast::ExprAttribute<'_>,
    ) -> Result<Expr, String> {
        use crate::classes::AttributeDelegate;
        let name = attribute.attr().as_str();
        if let Type::Class(id) = receiver.ty
            && let class = &self.classes.declarations.definitions[id]
            && (class.text_wrapper() || class.attribute_delegate.is_some())
            && !class.concrete_methods.contains(name)
            && !class.static_bindings.contains_key(name)
            && !class.fields.iter().any(|field| field.name == name)
            && crate::classes::stream_member(name)
        {
            let slot = match &class.attribute_delegate {
                None => 0,
                Some(AttributeDelegate::Field(index)) => *index,
                Some(AttributeDelegate::Method(method)) => {
                    let Some(sig) = self.classes.methods[id].get(method) else {
                        return Err(error(
                            self.source,
                            &attribute,
                            "stream factory is unavailable",
                        ));
                    };
                    let sig = if let Some(inference) = self.inference {
                        inference.callable_signature(sig, 1, None, self, &attribute)?
                    } else {
                        Cow::Borrowed(sig)
                    };
                    if !matches!(
                        sig.returns,
                        Type::TextWrapper
                            | Type::StringIO
                            | Type::TextIO
                            | Type::BytesIO
                            | Type::BinaryIO
                    ) {
                        return Err(error(
                            self.source,
                            &attribute,
                            "expected a native stream factory",
                        ));
                    }
                    self.calls.insert(sig.id);
                    return Ok(Expr {
                        ty: sig.returns,
                        kind: ExprKind::Call(sig.id, ir::CallArgs::positional(vec![receiver])),
                    });
                }
            };
            let ty = self.read_field_type(id, slot)?;
            if self.types.is_line_stream(ty) {
                return Ok(Expr {
                    ty,
                    kind: ExprKind::Field(Box::new(receiver), slot),
                });
            }
        }
        Ok(receiver)
    }

    pub(super) fn wrapper_attribute(&self, receiver: &Expr, name: &str) -> Option<Expr> {
        let (ty, op) = match name {
            "buffer" => (
                self.types.optional(Type::BinaryIO),
                Builtin::TextWrapperBuffer { detach: false },
            ),
            "encoding" | "errors" => (
                Type::Str,
                Builtin::TextMetadata {
                    errors: name == "errors",
                },
            ),
            "closed" => (Type::Bool, Builtin::FileQuery(FileQuery::Closed)),
            "line_buffering" => (Type::Bool, Builtin::FileQuery(FileQuery::LineBuffering)),
            "write_through" => (Type::Bool, Builtin::FileQuery(FileQuery::WriteThrough)),
            _ => return None,
        };
        Some(Expr {
            ty,
            kind: ExprKind::Builtin(op, vec![receiver.clone()]),
        })
    }

    pub(super) fn stream_method(
        &mut self,
        receiver: &Expr,
        name: &str,
        call: ast::ExprCall<'_>,
    ) -> Result<Option<Expr>, String> {
        let (ty, op) = match name {
            "read" | "readline" if receiver.ty == Type::TextWrapper => {
                let integer = self.types.optional(Type::Int);
                let none = self.coerce(Expr::none(), integer, &call)?;
                let params = [ParameterKind::PositionalOnly.parameter("size", integer, Some(none))];
                let args = self.arguments(call, &params, Some(receiver.clone()))?;
                return Ok(Some(self.ordered_builtin(
                    Builtin::TextWrapperRead {
                        line: name == "readline",
                    },
                    Type::Str,
                    args,
                )));
            }
            "readable" => (Type::Bool, Builtin::FileQuery(FileQuery::Readable)),
            "writable" => (Type::Bool, Builtin::FileQuery(FileQuery::Writable)),
            "seekable" => (Type::Bool, Builtin::FileQuery(FileQuery::Seekable)),
            "isatty" => (Type::Bool, Builtin::FileQuery(FileQuery::Isatty)),
            "detach" if receiver.ty == Type::TextWrapper => {
                (Type::BinaryIO, Builtin::TextWrapperBuffer { detach: true })
            }
            _ => return Ok(None),
        };
        let args = self.arguments(call, &[], Some(receiver.clone()))?;
        Ok(Some(self.ordered_builtin(op, ty, args)))
    }
}
