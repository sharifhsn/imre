//! Native codec registry lookup and stateless byte/text conversion.
use super::calls::parameter;
use super::*;
use crate::ir::WriterOperation as Writer;

/// Select the strict decoder for a checked literal encoding.
pub(super) fn bytes_decoder(encoding: &str) -> Option<Builtin> {
    if encoding.eq_ignore_ascii_case("ascii") {
        Some(Builtin::DecodeAscii)
    } else if matches!(encoding, "utf-8" | "utf8" | "UTF-8" | "UTF8") {
        Some(Builtin::Decode)
    } else if ["latin-1", "latin1", "iso-8859-1", "iso8859-1"]
        .iter()
        .any(|alias| encoding.eq_ignore_ascii_case(alias))
    {
        Some(Builtin::DecodeLatin1)
    } else {
        None
    }
}

/// `("punycode")`, with strict errors, on str.encode or bytes.decode.
pub(super) fn names_punycode(call: &ast::ExprCall) -> bool {
    call.arguments.keywords.is_empty()
        && matches!(
            call.arguments.args.as_ref(),
            [ast::Expr::StringLiteral(name)] if name.value.to_str() == "punycode"
        )
}

pub(super) fn writer(op: Writer, ty: Type, args: Vec<Expr>) -> Expr {
    Expr {
        ty,
        kind: ExprKind::Builtin(Builtin::CodecWriter(op), args),
    }
}

fn argument_type(types: &Types, ty: Type) -> Option<String> {
    Some(match ty {
        Type::Int | Type::Float | Type::Bool | Type::None | Type::Bytes => ty.to_string(),
        Type::List(_) | Type::ListInt => "list".into(),
        Type::Tuple(_) => "tuple".into(),
        Type::Dict(_) => "dict".into(),
        Type::FrozenStrings | Type::Set(_) => types.set_name(ty).into(),
        _ => return None,
    })
}

impl Checker<'_> {
    /// Resolve the class through the same codec entry used by lookup().encode/decode.
    pub(super) fn codec_getwriter(&mut self, call: &ast::ExprCall) -> Result<Expr, String> {
        let args = self.arguments(call, &[parameter("encoding", Type::Str, None)], None)?;
        let info = self.ordered_builtin(Builtin::CodecLookup, Type::CodecInfo, args);
        Ok(writer(Writer::Class, Type::CodecWriterClass, vec![info]))
    }

    pub(super) fn codec_writer_new(
        &mut self,
        class: Expr,
        call: &ast::ExprCall,
    ) -> Result<Expr, String> {
        let params = [
            parameter("stream", Type::BinaryIO, None),
            parameter("errors", Type::Str, Some(unpacking::string("strict"))),
        ];
        let args = self.arguments_with(call, &params, Some(class), |checker, index, node| {
            let value = checker.evaluated_argument(node)?;
            checker
                .coerce(value, params[index].ty, node)
                .map_err(|_| checker.object_builtin_error("codec stream writer", node))
        })?;
        // The factory protocol declares positional-only parameters. These concrete
        // codecs use the ordinary StreamWriter(stream, errors) initializer.
        for keyword in &call.arguments.keywords {
            self.graph
                .checked_positional_keyword(self.module, keyword.range());
        }
        Ok(self.ordered_builtin(Builtin::CodecWriter(Writer::New), Type::CodecWriter, args))
    }

    pub(super) fn codec_writer_method(
        &mut self,
        receiver: Expr,
        attr: &ast::ExprAttribute,
        call: &ast::ExprCall,
    ) -> Result<Expr, String> {
        let (op, params) = match attr.attr.as_str() {
            "write" => (Writer::Write, vec![parameter("object", Type::Str, None)]),
            "flush" => (Writer::Flush, vec![]),
            "close" => (Writer::Close, vec![]),
            "reset" => (Writer::Reset, vec![]),
            _ => return Err(error(self.source, attr, "unsupported stream writer method")),
        };
        let args = self.arguments(call, &params, Some(receiver))?;
        Ok(self.ordered_builtin(Builtin::CodecWriter(op), Type::None, args))
    }

    /// Bind str.encode's two options after evaluating its receiver and arguments in source order.
    pub(super) fn str_encode(
        &mut self,
        receiver: Expr,
        call: &ast::ExprCall,
    ) -> Result<Expr, String> {
        if call.arguments.is_empty() {
            return Ok(Expr {
                ty: Type::Bytes,
                kind: ExprKind::Builtin(Builtin::Encode, vec![receiver]),
            });
        }
        self.codec_options(receiver, call, "encode", Type::Bytes)
    }

    /// `data.decode(encoding, errors)` whose codec or error handler is named at run time.
    pub(super) fn bytes_decode(
        &mut self,
        receiver: Expr,
        call: &ast::ExprCall,
    ) -> Result<Expr, String> {
        self.codec_options(receiver, call, "decode", Type::Str)
    }

    /// `str(data, encoding, errors)`: decoding a bytes object, with either option given
    /// by position or by name. `None` leaves every other spelling to the general call.
    pub(super) fn str_decoding_call(
        &mut self,
        call: &ast::ExprCall,
    ) -> Result<Option<Expr>, String> {
        const NAMES: [&str; 3] = ["object", "encoding", "errors"];
        let arguments = &call.arguments;
        // The role of each argument in source order, which is also evaluation order.
        let mut roles = Vec::with_capacity(3);
        for (index, argument) in arguments.args.iter().enumerate() {
            if argument.is_starred_expr() || index >= NAMES.len() {
                return Ok(None);
            }
            roles.push((index, argument));
        }
        for keyword in &arguments.keywords {
            let Some(role) = keyword
                .arg
                .as_ref()
                .and_then(|name| NAMES.iter().position(|known| *known == name.as_str()))
            else {
                return Ok(None);
            };
            if roles.iter().any(|(taken, _)| *taken == role) {
                return Ok(None);
            }
            roles.push((role, &keyword.value));
        }
        let role = |wanted: usize| roles.iter().position(|(role, _)| *role == wanted);
        let (Some(object), encoding, errors) = (role(0), role(1), role(2)) else {
            return Ok(None);
        };
        if encoding.is_none() && errors.is_none() {
            return Ok(None);
        }
        // The two literal single-byte decoders keep their direct calls.
        let direct = match (arguments.args.as_ref(), arguments.keywords.as_ref()) {
            ([_, ast::Expr::StringLiteral(name)], []) => bytes_decoder(name.value.to_str())
                .filter(|op| matches!(op, Builtin::DecodeAscii | Builtin::DecodeLatin1)),
            _ => None,
        };
        let mut values = Vec::with_capacity(3);
        for (role, node) in &roles {
            let value = self.expr(node)?;
            values.push(match (*role, value.ty) {
                (0, Type::Bytes) => value,
                // Decoding reads the buffer as it is now.
                (0, Type::ByteArray) => Expr {
                    ty: Type::Bytes,
                    kind: ExprKind::Builtin(Builtin::Bytes, vec![value]),
                },
                (0, _) => {
                    return Err(error(
                        self.source,
                        *node,
                        "str() with an encoding or an error handler decodes bytes or a bytearray",
                    ));
                }
                (_, Type::Str | Type::StrLiteral(_)) => Self::string_value(value),
                _ => {
                    return Err(error(
                        self.source,
                        *node,
                        "str() takes its encoding and its error handler as strings",
                    ));
                }
            });
        }
        if let Some(direct) = direct {
            values.truncate(1);
            return Ok(Some(Expr {
                ty: Type::Str,
                kind: ExprKind::Builtin(direct, values),
            }));
        }
        let mut order = vec![object];
        for (option, default) in [(encoding, "utf-8"), (errors, "strict")] {
            order.push(option.unwrap_or_else(|| {
                values.push(unpacking::string(default));
                values.len() - 1
            }));
        }
        Ok(Some(self.ordered_builtin(
            Builtin::BytesDecodeOptions,
            Type::Str,
            ir::CallArgs {
                values,
                order,
                site: ir::CallSite::None,
                exhaustive_enum_match: false,
            },
        )))
    }

    /// The shared `(encoding="utf-8", errors="strict")` binding of `str.encode` and
    /// `bytes.decode`, with CPython's argument errors.
    fn codec_options(
        &mut self,
        receiver: Expr,
        call: &ast::ExprCall,
        method: &str,
        returns: Type,
    ) -> Result<Expr, String> {
        let mut values = vec![receiver];
        for node in &call.arguments.args {
            values.push(Self::string_value(self.expr(node)?));
        }
        for keyword in &call.arguments.keywords {
            if keyword.arg.is_none() {
                return Err(error(
                    self.source,
                    keyword,
                    "expanded keyword arguments are unsupported",
                ));
            }
            values.push(Self::string_value(self.expr(&keyword.value)?));
        }
        let positional = call.arguments.args.len();
        let count = values.len() - 1;
        if let Some(extra) = call.arguments.args.get(2) {
            self.graph
                .checked_excess_argument(self.module, extra.range());
        }
        let mut binding_error = None;
        let names = ["encoding", "errors"];
        let mut order = [0; 3];
        for (i, slot) in order.iter_mut().enumerate().take(positional + 1) {
            *slot = i;
        }
        for (i, kw) in call.arguments.keywords.iter().enumerate() {
            let key = kw.arg.as_ref().unwrap().as_str();
            let Some(slot) = names.iter().position(|name| *name == key).map(|i| i + 1) else {
                self.graph
                    .checked_keywords(self.module, std::iter::once(kw.range()));
                binding_error.get_or_insert_with(|| {
                    format!("{method}() got an unexpected keyword argument '{key}'")
                });
                continue;
            };
            if order[slot] != 0 {
                self.graph.checked_repeated_keyword(self.module, kw.range());
                binding_error.get_or_insert_with(|| {
                    format!("argument for {method}() given by name ('{key}') and position ({slot})")
                });
                continue;
            }
            order[slot] = positional + i + 1;
        }
        if count > 2 {
            let kind = if positional == 0 {
                "keyword arguments"
            } else {
                "arguments"
            };
            binding_error = Some(format!(
                "{method}() takes at most 2 {kind} ({count} given)"
            ));
        }
        if let Some(message) = binding_error {
            return Ok(Self::type_error_after(values, returns, message));
        }
        for (slot, default) in [(1, "utf-8"), (2, "strict")] {
            if order[slot] == 0 {
                order[slot] = values.len();
                values.push(unpacking::string(default));
            }
            let ty = values[order[slot]].ty;
            if ty != Type::Str {
                let name = names[slot - 1];
                let ty = argument_type(&self.types, ty).ok_or_else(|| {
                    error(
                        self.source,
                        call,
                        "a codec call requires concrete encoding and error handler types",
                    )
                })?;
                return Ok(Self::type_error_after(
                    values,
                    returns,
                    format!("{method}() argument '{name}' must be str, not {ty}"),
                ));
            }
        }
        Ok(self.ordered_builtin(
            if returns == Type::Bytes {
                Builtin::StrEncodeOptions
            } else {
                Builtin::BytesDecodeOptions
            },
            returns,
            ir::CallArgs {
                values,
                order: order.to_vec(),
                site: ir::CallSite::None,
                exhaustive_enum_match: false,
            },
        ))
    }

    pub(super) fn codec_lookup(&mut self, call: &ast::ExprCall) -> Result<Expr, String> {
        if !call.arguments.keywords.is_empty() {
            return self.sys_type_error(
                call,
                Type::CodecInfo,
                "_codecs.lookup() takes no keyword arguments".into(),
            );
        }
        let [name] = call.arguments.args.as_slice() else {
            return self.sys_type_error(
                call,
                Type::CodecInfo,
                format!(
                    "_codecs.lookup() takes exactly one argument ({} given)",
                    call.arguments.args.len()
                ),
            );
        };
        let name = self.expr(name)?;
        if !matches!(name.ty, Type::Str | Type::StrLiteral(_)) {
            let ty = argument_type(&self.types, name.ty).ok_or_else(|| {
                error(
                    self.source,
                    call,
                    "codec lookup needs a concrete encoding name",
                )
            })?;
            return self.sys_type_error(
                call,
                Type::CodecInfo,
                format!("lookup() argument must be str, not {ty}"),
            );
        }
        Ok(Expr {
            ty: Type::CodecInfo,
            kind: ExprKind::Builtin(Builtin::CodecLookup, vec![Self::string_value(name)]),
        })
    }

    /// Codecs return (converted, consumed). Capture the input once before the
    /// error handler expression so its length and conversion see the same value.
    pub(super) fn codec_method(
        &mut self,
        receiver: Expr,
        attr: &ast::ExprAttribute,
        call: &ast::ExprCall,
    ) -> Result<Expr, String> {
        let (op, input_type, result_type) = match attr.attr.as_str() {
            "streamwriter" => {
                let class = writer(Writer::Class, Type::CodecWriterClass, vec![receiver]);
                return self.codec_writer_new(class, call);
            }
            "encode" => (Builtin::CodecEncode, Type::Str, Type::Bytes),
            "decode" => (Builtin::CodecDecode, Type::Bytes, Type::Str),
            _ => {
                return Err(error(
                    self.source,
                    attr,
                    "codec entry supports native encode and decode",
                ));
            }
        };
        self.reject_builtin_keywords(call)?;
        let (input, errors) = match call.arguments.args.as_slice() {
            [input] => (input, unpacking::string("strict")),
            [input, errors] => (input, self.expr_expected(errors, Type::Str)?),
            _ => {
                return Err(error(
                    self.source,
                    call,
                    "codec conversion takes a value and an optional error handler",
                ));
            }
        };
        let input = self.expr_expected(input, input_type)?;
        let entry_slot = self.hidden(Type::CodecInfo);
        let input_slot = self.hidden(input_type);
        let converted = Expr {
            ty: result_type,
            kind: ExprKind::Builtin(
                op,
                vec![self.local(entry_slot), self.local(input_slot), errors],
            ),
        };
        let consumed = Expr {
            ty: Type::Int,
            kind: ExprKind::Builtin(Builtin::Len, vec![self.local(input_slot)]),
        };
        let tuple_type = self.types.tuple(vec![result_type, Type::Int]);
        Ok(Expr {
            ty: tuple_type,
            kind: ExprKind::Scope {
                body: vec![
                    Statement::Assign(entry_slot, receiver),
                    Statement::Assign(input_slot, input),
                ],
                value: Box::new(Expr {
                    ty: tuple_type,
                    kind: ExprKind::Tuple(vec![converted, consumed]),
                }),
                clear: vec![input_slot, entry_slot],
            },
        })
    }
}
