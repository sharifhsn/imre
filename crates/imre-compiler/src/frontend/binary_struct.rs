//! Check struct formats once and emit fixed offsets and a concrete tuple type.

use super::*;

struct Format {
    size: u32,
    fields: Vec<Type>,
    layout: Vec<u8>,
}

impl Format {
    fn parse(text: &str, size_only: bool) -> StdResult<Self, String> {
        let mut codes = text.bytes().peekable();
        let order = codes.next_if(|c| b"@=<>!".contains(c)).unwrap_or(b'@');
        let native = order == b'@';
        let little =
            order == b'<' || (matches!(order, b'@' | b'=') && cfg!(target_endian = "little"));
        let mut fmt = Self {
            size: 0,
            fields: vec![],
            layout: vec![u8::from(little)],
        };
        const LIMIT: u32 = 64 << 20;
        while let Some(mut code) = codes.next() {
            if code.is_ascii_whitespace() || code == 11 {
                continue;
            }
            let mut count = 1;
            if code.is_ascii_digit() {
                count = 0;
                while code.is_ascii_digit() {
                    count = count * 10 + u32::from(code - b'0');
                    if count > LIMIT {
                        return Err("native struct repeat count exceeds 64 MiB".into());
                    }
                    code = codes
                        .next()
                        .ok_or("struct repeat count needs a format code")?;
                }
            }
            let (ty, width) = match code {
                b'b' | b'B' => (Type::Int, 1),
                b'h' | b'H' => (Type::Int, 2),
                b'i' | b'I' => (Type::Int, 4),
                b'l' | b'L' => (
                    Type::Int,
                    if native {
                        size_of::<std::ffi::c_long>() as u32
                    } else {
                        4
                    },
                ),
                b'q' | b'Q' => (Type::Int, 8),
                b'n' | b'N' if native => (Type::Int, 8),
                b'P' if native && size_only => (Type::Int, size_of::<usize>() as u32),
                b'?' => (Type::Bool, 1),
                b'f' => (Type::Float, 4),
                b'd' => (Type::Float, 8),
                b'c' => (Type::Bytes, 1),
                b's' => (Type::Bytes, std::mem::replace(&mut count, 1)),
                b'x' => (Type::None, 1),
                _ => {
                    return Err(format!(
                        "unsupported native struct format code {:?}",
                        char::from(code)
                    ));
                }
            };
            if native && code != b's' {
                fmt.size = fmt.size.next_multiple_of(width);
            }
            let end = fmt.size + count * width;
            if end > LIMIT {
                return Err("native struct layout exceeds 64 MiB".into());
            }
            if code != b'x' {
                if fmt.fields.len() + count as usize > 256 {
                    return Err("native struct layout exceeds 256 fields".into());
                }
                for i in 0..count {
                    fmt.fields.push(ty);
                    fmt.layout.push(code);
                    fmt.layout.extend((fmt.size + i * width).to_le_bytes());
                    fmt.layout.extend(width.to_le_bytes());
                }
            }
            fmt.size = end;
        }
        Ok(fmt)
    }
}

impl Checker<'_> {
    fn struct_format(&self, id: usize) -> String {
        self.types.literal_strings(Type::StrLiteral(id)).unwrap()[0].clone()
    }

    pub(super) fn binary_struct_member(
        &mut self,
        attr: ast::ExprAttribute<'_>,
        receiver: Expr,
        id: usize,
    ) -> Result<Expr, String> {
        let text = self.struct_format(id);
        let value = match attr.attr().as_str() {
            "format" => Expr {
                ty: Type::Str,
                kind: ExprKind::Str(text),
            },
            "size" => Expr::integer(Format::parse(&text, true)?.size),
            _ => {
                return Err(error(
                    self.source,
                    &attr,
                    "unsupported native struct.Struct attribute",
                ));
            }
        };
        let mut scope = calls::ArgumentScope::default();
        scope.hold(self, receiver);
        Ok(scope.finish(value))
    }

    pub(super) fn binary_struct_call(
        &mut self,
        call: ast::ExprCall<'_>,
        operation: &str,
        receiver: Option<(Expr, usize)>,
    ) -> Result<Expr, String> {
        calls::reject_unpacking(call, self.source)?;
        if !call.arguments().keywords().is_empty() {
            return Err(error(
                self.source,
                &call,
                "native struct requires positional arguments",
            ));
        }
        let mut args = call.arguments().args();
        let mut scope = calls::ArgumentScope::default();
        let text = if let Some((obj, id)) = receiver {
            if !matches!(operation, "pack" | "unpack") {
                return Err(self.unsupported_builtin("struct.Struct method", &call));
            }
            scope.hold(self, obj);
            self.struct_format(id)
        } else {
            let Some((first, rest)) = args.split_first() else {
                return Err(error(
                    self.source,
                    &call,
                    "native struct requires a literal format string",
                ));
            };
            let ExprKind::Str(text) = self.expr(first)?.kind else {
                return Err(error(
                    self.source,
                    &first,
                    "native struct requires a literal format string",
                ));
            };
            args = rest;
            text
        };
        let fmt = Format::parse(&text, operation == "calcsize")
            .map_err(|message| error(self.source, &call, &message))?;
        let pack = operation == "pack";
        let (ty, fields) = match operation {
            "calcsize" if args.is_empty() => return Ok(Expr::integer(fmt.size)),
            "Struct" if args.is_empty() => {
                let Type::StrLiteral(id) = self.types.string_literal(vec![text]) else {
                    unreachable!()
                };
                return Ok(Expr {
                    ty: Type::BinaryStruct(id),
                    kind: ExprKind::Builtin(Builtin::NewPlainObject, vec![]),
                });
            }
            "pack" => (Type::Bytes, fmt.fields),
            "unpack" => (self.types.tuple(fmt.fields), vec![Type::Bytes]),
            _ => return Err(self.unsupported_builtin("struct", &call)),
        };
        if args.len() != fields.len() {
            return Err(error(
                self.source,
                &call,
                &format!(
                    "struct.{operation} expected {} values after the format",
                    fields.len()
                ),
            ));
        }
        let mut values = Vec::with_capacity(fields.len());
        for (arg, expected) in args.iter().zip(fields) {
            let mut value = self.expr(arg)?;
            if expected == Type::Int {
                value = powers::integer(value);
            }
            if value.ty != expected {
                return Err(error(
                    self.source,
                    &arg,
                    &format!("native struct.{operation} requires {expected} here"),
                ));
            }
            values.push(value);
        }
        Ok(scope.finish(Expr {
            ty,
            kind: ExprKind::Builtin(
                Builtin::BinaryStruct {
                    layout: fmt.layout,
                    size: fmt.size,
                    pack,
                },
                values,
            ),
        }))
    }
}
