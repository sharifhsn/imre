//! Bind text stream operations without losing the cursor when a StringIO is used as TextIO.

use super::calls::parameter;
use super::*;
use ir::StringIoOperation as Op;

/// The C constructor accepts keywords; its cursor and read methods take positional arguments only.
/// Stream capabilities raise on a closed StringIO, including those that are false.
fn string_io_flag(receiver: &Expr, enabled: bool) -> Expr {
    let open = Expr {
        ty: Type::Bool,
        kind: ExprKind::Builtin(Builtin::StringIo(Op::Capability), vec![receiver.clone()]),
    };
    if enabled { open } else { Expr::not(open) }
}

impl Checker<'_> {
    pub(super) fn string_io_attribute(&self, receiver: &Expr, name: &str) -> Option<Expr> {
        let none = Expr::none();
        let (check, value) = match name {
            "newlines" => {
                return Some(Expr {
                    ty: self.types.text_newlines_result(),
                    kind: ExprKind::Builtin(
                        Builtin::StringIo(Op::Newlines),
                        vec![receiver.clone()],
                    ),
                });
            }
            "encoding" | "errors" => (receiver.clone(), none),
            "line_buffering" => return Some(string_io_flag(receiver, false)),
            _ => return None,
        };
        Some(Expr {
            ty: value.ty,
            kind: ExprKind::Scope {
                body: vec![Statement::Expr(check)],
                value: Box::new(value),
                clear: Vec::new(),
            },
        })
    }

    fn text_stream_write(
        &self,
        receiver: Expr,
        text: Expr,
        node: &impl Ranged,
    ) -> Result<Expr, String> {
        if matches!(text.ty, Type::Str | Type::StrLiteral(_)) {
            return Ok(Expr {
                ty: Type::Int,
                kind: ExprKind::Builtin(
                    Builtin::TextWrite,
                    vec![receiver, self.coerce(text, Type::Str, node)?],
                ),
            });
        }
        let name = match text.ty {
            Type::None => "NoneType",
            Type::Int => "int",
            Type::Bool => "bool",
            Type::Float => "float",
            Type::Bytes => "bytes",
            Type::List(_) | Type::ListInt => "list",
            Type::Tuple(_) => "tuple",
            Type::Dict(_) => "dict",
            Type::Set(_) => "set",
            Type::Class(id) => &self.classes.declarations.definitions[id].name,
            _ => {
                return Err(error(
                    self.source,
                    node,
                    "unsupported text stream write value",
                ));
            }
        };
        let memory = unpacking::string(format!("string argument expected, got '{name}'"));
        let message = if receiver.ty == Type::StringIO {
            memory
        } else {
            // writelines roots the receiver in a local. A TextIO parameter
            // may still hold a StringIO with its own write diagnostic.
            debug_assert!(matches!(receiver.kind, ExprKind::Local(_)));
            let is_memory = Expr {
                ty: Type::Bool,
                kind: ExprKind::Builtin(
                    Builtin::IsInstance(vec![ir::InstanceType::Exact(Type::StringIO)]),
                    vec![receiver.clone()],
                ),
            };
            let file = unpacking::string(format!("write() argument must be str, not {name}"));
            Expr {
                ty: Type::Str,
                kind: ExprKind::Conditional(Box::new(is_memory), Box::new(memory), Box::new(file)),
            }
        };
        Ok(calls::type_error_message(
            Type::Int,
            vec![receiver, text],
            message,
        ))
    }

    pub(super) fn text_readlines(
        &mut self,
        file: Expr,
        call: &ast::ExprCall,
    ) -> Result<Expr, String> {
        let integer = self.types.optional(Type::Int);
        let none = self.coerce(Expr::none(), integer, call)?;
        let hint = ParameterKind::PositionalOnly.parameter("hint", integer, Some(none));
        let args = self.arguments(call, &[hint], Some(file))?;
        Ok(self.ordered_builtin(Builtin::TextReadlines, self.types.list(Type::Str), args))
    }

    /// Use the ordinary iteration lowering. A type error in a later line must
    /// leave earlier writes visible and the input at that failing item.
    pub(super) fn text_writelines(
        &mut self,
        file: Expr,
        lines: &ast::Expr,
    ) -> Result<Expr, String> {
        let slot = self.hidden(file.ty);
        let mut body = vec![Statement::Assign(slot, file)];
        let mut clear = vec![slot];
        let open = Statement::Expr(Expr {
            ty: Type::None,
            kind: ExprKind::Builtin(Builtin::TextEnter, vec![self.local(slot)]),
        });
        // A fresh empty list needs a layout. Otherwise infer the iterable's
        // actual element type: writelines checks each item only after pulling.
        let hint =
            matches!(lines, ast::Expr::List(list) if list.elts.is_empty()).then_some(Type::Str);
        let input = self.expansion_input(lines, hint)?;
        let input = match input {
            Iteration::Container {
                iterable,
                items: false,
            } if self.types.fields(iterable.ty).is_some() => {
                let captured = self.hidden(iterable.ty);
                body.push(Statement::Assign(captured, iterable));
                clear.push(captured);
                body.push(open);
                Iteration::Container {
                    iterable: self.local(captured),
                    items: false,
                }
            }
            input => {
                let mut input = self.prepare_iteration(input, lines, false)?;
                input.evaluate.push(open);
                Iteration::Prepared(input)
            }
        };
        body.extend(self.expand_items(input, lines, |checker, item| {
            Ok(vec![Statement::Expr(checker.text_stream_write(
                checker.local(slot),
                item,
                lines,
            )?)])
        })?);
        Ok(Expr {
            ty: Type::None,
            kind: ExprKind::Scope {
                body,
                clear,
                value: Box::new(Expr::none()),
            },
        })
    }
    /// Like the file iteration path, iter checks closed state immediately, and
    /// returns the original stream with its shared character position.
    pub(super) fn open_string_io(&mut self, stream: Expr) -> Expr {
        let slot = self.hidden(Type::StringIO);
        Expr {
            ty: Type::StringIO,
            kind: ExprKind::Scope {
                body: vec![
                    Statement::Assign(slot, stream),
                    Statement::Expr(Expr {
                        ty: Type::None,
                        kind: ExprKind::Builtin(Builtin::TextEnter, vec![self.local(slot)]),
                    }),
                ],
                value: Box::new(self.local(slot)),
                clear: vec![slot],
            },
        }
    }

    /// Distinguish the omitted newline (LF) from a supplied None (universal newlines).
    pub(super) fn string_io(&mut self, call: &ast::ExprCall) -> Result<Expr, String> {
        let string = self.types.optional(Type::Str);
        let none = self.coerce(Expr::none(), string, call)?;
        let lf = self.coerce(
            Expr {
                ty: Type::Str,
                kind: ExprKind::Str("\n".into()),
            },
            string,
            call,
        )?;
        let params = [
            parameter("initial_value", string, Some(none)),
            parameter("newline", string, Some(lf)),
        ];
        let args = self.arguments(call, &params, None)?;
        Ok(self.ordered_builtin(Builtin::StringIo(Op::New), Type::StringIO, args))
    }

    /// Keep the stream rooted across user iteration and check each item at write time.
    pub(super) fn string_io_protocol(
        &mut self,
        receiver: &Expr,
        name: &str,
        call: &ast::ExprCall,
    ) -> Result<Option<Expr>, String> {
        let value = match (name, call.arguments.args.as_ref()) {
            ("write", [value]) => {
                let text = self.expr(value)?;
                self.text_stream_write(receiver.clone(), text, value)?
            }
            ("__iter__", []) => self.open_string_io(receiver.clone()),
            ("__next__", []) => self.next_value(receiver.clone(), &[], call)?,
            ("writable" | "readable" | "seekable", []) => string_io_flag(receiver, true),
            ("isatty", []) => Expr {
                ty: Type::Bool,
                // The inherited _IOBase method uses its own closed-file error.
                kind: ExprKind::Scope {
                    body: vec![Statement::Expr(Expr {
                        ty: Type::None,
                        kind: ExprKind::Builtin(Builtin::TextEnter, vec![receiver.clone()]),
                    })],
                    value: Box::new(Expr::boolean(false)),
                    clear: Vec::new(),
                },
            },
            _ => return Ok(None),
        };
        Ok(Some(value))
    }

    /// Keep the receiver rooted while evaluating explicit arguments in source order.
    pub(super) fn string_io_method(
        &mut self,
        file: Expr,
        name: &str,
        call: &ast::ExprCall,
    ) -> Result<Expr, String> {
        let integer = self.types.optional(Type::Int);
        let none = self.coerce(Expr::none(), integer, call)?;
        let pos = ParameterKind::PositionalOnly;
        let size = || pos.parameter("size", integer, Some(none.clone()));
        let (op, returns, params) = match name {
            "getvalue" => (Op::Value, Type::Str, vec![]),
            "read" | "readline" => (Op::Read, Type::Str, vec![size()]),
            "seek" => (
                Op::Seek,
                Type::Int,
                vec![
                    pos.parameter("pos", Type::Int, None),
                    pos.parameter("whence", Type::Int, Some(Expr::integer(0))),
                ],
            ),
            "tell" => (Op::Position, Type::Int, vec![]),
            "truncate" => (Op::Position, Type::Int, vec![size()]),
            _ => unreachable!("only StringIO-specific method names reach this binder"),
        };
        let mut args = self.arguments(call, &params, Some(file))?;
        let mut append = |value| {
            args.order.push(args.values.len());
            args.values.push(value);
        };
        if name == "tell" {
            append(none);
        }
        if matches!(op, Op::Read | Op::Position) {
            append(Expr::boolean(matches!(name, "readline" | "truncate")));
        }
        Ok(self.ordered_builtin(Builtin::StringIo(op), returns, args))
    }
}
