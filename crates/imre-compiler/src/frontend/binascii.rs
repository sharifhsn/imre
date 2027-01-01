//! Bind binascii and the standard library's base64 wrappers in Python call order.

use super::*;
use ruff_python_ast::CmpOp;

fn bytes_op(op: Builtin, args: Vec<Expr>) -> Expr {
    Expr {
        ty: Type::Bytes,
        kind: ExprKind::Builtin(op, args),
    }
}

impl Checker<'_> {
    /// Bind operands in source order.
    fn exact_base_codec_args(
        &mut self,
        call: ast::ExprCall<'_>,
        name: &'static str,
        params: &[calls::Parameter],
        accepts_text: bool,
    ) -> Result<(calls::ArgumentScope, Vec<Expr>), String> {
        let short = name.strip_prefix("base64.").unwrap();
        if !self
            .graph
            .session
            .is_stdlib_function(self.module, call.func(), "base64", short)
        {
            return Err(self.unsupported_builtin(name, &call));
        }
        let args = self
            .arguments_with(call, params, None, |checker, _, node| {
                checker.evaluated_argument(node)
            })
            .map_err(|_| self.unsupported_builtin(name, &call))?;
        let input = args.values[args.order[0]].ty;
        let text = accepts_text && matches!(input, Type::Str | Type::StrLiteral(_));
        if (input != Type::Bytes && !text)
            || params[1..]
                .iter()
                .zip(&args.order[1..])
                .any(|(param, &i)| args.values[i].ty != param.ty)
        {
            return Err(self.unsupported_builtin(name, &call));
        }
        let mut scope = calls::ArgumentScope::default();
        let values: Vec<_> = args
            .values
            .into_iter()
            .map(|v| scope.hold(self, v))
            .collect();

        Ok((
            scope,
            args.order.iter().map(|&i| values[i].clone()).collect(),
        ))
    }

    pub(super) fn base32_codec(
        &mut self,
        call: ast::ExprCall<'_>,
        name: &'static str,
    ) -> Result<Expr, String> {
        let decode = matches!(name, "base64.b32decode" | "base64.b32hexdecode");
        let hex = matches!(name, "base64.b32hexencode" | "base64.b32hexdecode");
        let kind = ParameterKind::PositionalOrKeyword;
        let mut params = vec![kind.parameter("s", Type::Bytes, None)];
        if decode {
            params.push(kind.parameter("casefold", Type::Bool, Some(Expr::boolean(false))));
        }
        if name == "base64.b32decode" {
            params.push(kind.parameter("map01", Type::None, Some(Expr::none())));
        }
        let (scope, args) = self.exact_base_codec_args(call, name, &params, decode)?;
        let mut values = vec![args[0].clone(), Expr::boolean(hex)];
        let op = if decode {
            values.push(args[1].clone());
            Builtin::Base32Decode
        } else {
            Builtin::Base32Encode
        };
        Ok(scope.finish(bytes_op(op, values)))
    }

    /// Lower exact bytes and boolean options. Formatting and custom protocols use the bundled wrapper.
    pub(super) fn base85_encode(
        &mut self,
        call: ast::ExprCall<'_>,
        name: &'static str,
    ) -> Result<Expr, String> {
        let short = name.strip_prefix("base64.").unwrap();
        let positional = ParameterKind::PositionalOrKeyword;
        let ascii = short == "a85encode";
        let mut params = vec![positional.parameter(
            if short == "z85encode" { "s" } else { "b" },
            Type::Bytes,
            None,
        )];
        if short != "z85encode" {
            let kind = if ascii {
                ParameterKind::KeywordOnly
            } else {
                positional
            };
            params.push(kind.parameter("pad", Type::Bool, Some(Expr::boolean(false))));
        }
        if ascii {
            params.push(ParameterKind::KeywordOnly.parameter(
                "foldspaces",
                Type::Bool,
                Some(Expr::boolean(false)),
            ));
        }
        let (scope, args) = self.exact_base_codec_args(call, name, &params, false)?;
        let option = |i: usize| args.get(i).cloned().unwrap_or_else(|| Expr::boolean(false));
        let alphabet: &[u8; 85] = match short {
            "a85encode" => br##"!"#$%&'()*+,-./0123456789:;<=>?@ABCDEFGHIJKLMNOPQRSTUVWXYZ[\]^_`abcdefghijklmnopqrstu"##,
            "b85encode" => b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz!#$%&()*+-;<=>?@^_`{|}~",
            "z85encode" => b"0123456789abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ.-:+=^!/*?&<>()[]{}@%$#",
            _ => unreachable!(),
        };
        Ok(scope.finish(bytes_op(
            Builtin::Base85Encode {
                alphabet,
                foldnuls: ascii,
            },
            vec![args[0].clone(), option(1), option(2)],
        )))
    }

    /// Resolve the bytes buffer before invoking the seed's integer index protocol.
    pub(super) fn adler32(&mut self, call: ast::ExprCall<'_>) -> Result<Expr, String> {
        let one = Expr::integer(1);
        let params = [
            ParameterKind::PositionalOnly.parameter("data", Type::Bytes, None),
            ParameterKind::PositionalOnly.parameter("value", Type::Int, Some(one)),
        ];
        let args = self.arguments_with(call, &params, None, |checker, _, node| {
            checker.evaluated_argument(node)
        })?;
        let mut scope = calls::ArgumentScope::default();
        let values: Vec<_> = args
            .values
            .into_iter()
            .map(|v| scope.hold(self, v))
            .collect();
        let data = values[args.order[0]].clone();
        if data.ty != Type::Bytes {
            let name = self.known_nonbuffer_type(data.ty).ok_or_else(|| {
                error(
                    self.source,
                    &call,
                    "adler32 requires a known native bytes-like input",
                )
            })?;
            return Ok(scope.finish(calls::type_error(
                Type::Int,
                vec![],
                format!("a bytes-like object is required, not '{name}'"),
            )));
        }
        let mut seed = values[args.order[1]].clone();
        if let Some(node) = call.arguments().args().get(1) {
            seed = self.index_word(seed, node, false)?;
        }
        Ok(scope.finish(Expr {
            ty: Type::Int,
            kind: ExprKind::Builtin(Builtin::Adler32, vec![data, seed]),
        }))
    }

    pub(super) fn known_nonbuffer_type(&self, ty: Type) -> Option<&str> {
        match ty {
            Type::Str | Type::StrLiteral(_) => Some("str"),
            // Python classes can implement the buffer protocol.
            Type::Class(_) => None,
            _ => self.exact_argument_type_name(ty),
        }
    }

    fn codec_buffer(
        &self,
        input: Expr,
        decode: bool,
        wrapper: bool,
        at: ast::ExprCall<'_>,
    ) -> Result<Expr, String> {
        let ty = input.ty;
        if ty == Type::Bytes {
            return Ok(input);
        }
        if decode && matches!(ty, Type::Str | Type::StrLiteral(_)) {
            return Ok(bytes_op(Builtin::BinasciiAsciiInput, vec![input]));
        }
        let Some(name) = self.known_nonbuffer_type(ty) else {
            return Err(error(
                self.source,
                &at,
                if wrapper {
                    "base64 requires a concrete bytes-like input or ASCII text for decoding"
                } else {
                    "binascii requires a concrete bytes-like input or ASCII text for decoding"
                },
            ));
        };
        let message = if decode && wrapper {
            format!("argument should be a bytes-like object or ASCII string, not '{name}'")
        } else if decode {
            format!("argument should be bytes, buffer or ASCII string, not '{name}'")
        } else {
            format!("a bytes-like object is required, not '{name}'")
        };
        Ok(calls::type_error(Type::Bytes, vec![input], message))
    }

    pub(super) fn binascii_unhexlify(
        &mut self,
        call: ast::ExprCall<'_>,
        name: &str,
    ) -> Result<Expr, String> {
        calls::reject_unpacking(call, self.source)?;
        if let (Some([value]), Some([])) = (
            call.arguments().args().as_array(),
            call.arguments().keywords().as_array(),
        ) {
            let input = self.evaluated_argument(value)?;
            let data = self.codec_buffer(input, true, false, call)?;
            return Ok(bytes_op(Builtin::BinasciiUnhexlify, vec![data]));
        }
        self.one_positional_error(call, name, "hexstr", Type::Bytes)
    }

    pub(super) fn binascii_base64(
        &mut self,
        call: ast::ExprCall<'_>,
        decode: bool,
    ) -> Result<Expr, String> {
        let params = [
            ParameterKind::PositionalOnly.parameter("data", Type::Bytes, None),
            ParameterKind::KeywordOnly.parameter(
                if decode { "strict_mode" } else { "newline" },
                Type::Bool,
                Some(Expr::boolean(!decode)),
            ),
        ];
        let args =
            self.arguments_with(call, &params, None, |c, _, arg| c.evaluated_argument(arg))?;
        let mut scope = calls::ArgumentScope::default();
        let values: Vec<_> = args
            .values
            .into_iter()
            .map(|v| scope.hold(self, v))
            .collect();
        let input = self.codec_buffer(values[args.order[0]].clone(), decode, false, call)?;
        let flag = self.test_truth(values[args.order[1]].clone(), &call)?;
        let op = if decode {
            Builtin::BinasciiDecode
        } else {
            Builtin::BinasciiEncode
        };
        Ok(scope.finish(bytes_op(op, vec![input, flag])))
    }

    pub(super) fn base64_codec(
        &mut self,
        call: ast::ExprCall<'_>,
        decode: bool,
    ) -> Result<Expr, String> {
        let kind = ParameterKind::PositionalOrKeyword;
        let mut params = vec![
            kind.parameter("s", Type::Bytes, None),
            kind.parameter("altchars", Type::None, Some(Expr::none())),
        ];
        if decode {
            params.push(kind.parameter("validate", Type::Bool, Some(Expr::boolean(false))));
        }
        let args =
            self.arguments_with(call, &params, None, |c, _, arg| c.evaluated_argument(arg))?;
        let mut scope = calls::ArgumentScope::default();
        let values: Vec<_> = args
            .values
            .into_iter()
            .map(|v| scope.hold(self, v))
            .collect();
        let input = self.codec_buffer(values[args.order[0]].clone(), decode, true, call)?;
        let data = if decode {
            input
        } else {
            bytes_op(Builtin::BinasciiEncode, vec![input, Expr::boolean(false)])
        };
        let alphabet = values[args.order[1]].clone();
        let data = if alphabet.ty == Type::None {
            data
        } else {
            // The original wrapper converts the input (or encodes it) before
            // validating altchars. This also roots it across later callbacks.
            let data = scope.hold(self, data);
            if let Some(payload) = self.types.payload(alphabet.ty) {
                let absent = Expr {
                    ty: Type::Bool,
                    kind: ExprKind::Builtin(Builtin::IsNone, vec![alphabet.clone()]),
                };
                let present = Expr {
                    ty: payload,
                    kind: ExprKind::Unwrap(Box::new(alphabet)),
                };
                let translated = self.base64_alphabet(data.clone(), present, decode, call)?;
                Expr {
                    ty: Type::Bytes,
                    kind: ExprKind::Conditional(
                        Box::new(absent),
                        Box::new(data),
                        Box::new(translated),
                    ),
                }
            } else {
                self.base64_alphabet(data, alphabet, decode, call)?
            }
        };
        let result = if decode {
            let flag = self.test_truth(values[args.order[2]].clone(), &call)?;
            bytes_op(Builtin::BinasciiDecode, vec![data, flag])
        } else {
            data
        };
        Ok(scope.finish(result))
    }

    // b64encode checks the length and formats the actual value before bytes.maketrans
    // checks the buffer protocol. Reuse native len and repr for exact non-buffer types.
    fn bad_encode_alphabet(&self, alphabet: Expr, name: &str) -> Expr {
        let length = Expr {
            ty: Type::Int,
            kind: ExprKind::Builtin(Builtin::Len, vec![alphabet.clone()]),
        };
        let two = Expr::integer(2);
        let correct_length = Expr {
            ty: Type::Bool,
            kind: ExprKind::Compare(vec![length, two], vec![CmpOp::Eq]),
        };
        let buffer_error = calls::type_error(
            Type::Bytes,
            vec![],
            format!("a bytes-like object is required, not '{name}'"),
        );
        let shown = Expr {
            ty: Type::Str,
            kind: ExprKind::Builtin(Builtin::Repr, vec![alphabet]),
        };
        let assertion = Expr {
            ty: Type::Exception,
            kind: ExprKind::Exception {
                kind: exception_kind("AssertionError").unwrap(),
                message: Some(Box::new(shown)),
            },
        };
        let length_error = bytes_op(Builtin::RaiseException, vec![assertion]);
        Expr {
            ty: Type::Bytes,
            kind: ExprKind::Conditional(
                Box::new(correct_length),
                Box::new(buffer_error),
                Box::new(length_error),
            ),
        }
    }

    fn base64_alphabet(
        &self,
        data: Expr,
        alphabet: Expr,
        decode: bool,
        at: ast::ExprCall<'_>,
    ) -> Result<Expr, String> {
        let alphabet = if decode {
            self.codec_buffer(alphabet, true, true, at)?
        } else {
            match alphabet.ty {
                Type::Bytes => alphabet,
                ty @ (Type::Str
                | Type::StrLiteral(_)
                | Type::ListInt
                | Type::List(_)
                | Type::Dict(_)
                | Type::Tuple(_))
                    if self.has_builtin_repr(ty) =>
                {
                    let name = if matches!(ty, Type::Str | Type::StrLiteral(_)) {
                        Some("str")
                    } else {
                        self.exact_argument_type_name(ty)
                    };
                    if let Some(name) = name {
                        return Ok(self.bad_encode_alphabet(alphabet, name));
                    }
                    return Err(error(
                        self.source,
                        &at,
                        "base64 encode altchars requires a known buffer or exact builtin container",
                    ));
                }
                ty @ (Type::Int | Type::Bool | Type::Float | Type::PlainObject) => {
                    let name = self.exact_argument_type_name(ty).unwrap();
                    return Ok(calls::type_error(
                        Type::Bytes,
                        vec![alphabet],
                        format!("object of type '{name}' has no len()"),
                    ));
                }
                _ => {
                    return Err(error(
                        self.source,
                        &at,
                        "base64 encode altchars requires concrete bytes or None",
                    ));
                }
            }
        };
        Ok(bytes_op(
            Builtin::Base64Translate,
            vec![data, alphabet, Expr::boolean(decode)],
        ))
    }
}
