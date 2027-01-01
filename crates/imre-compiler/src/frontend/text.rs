//! Binds native text methods without losing keyword evaluation order.

use super::calls::parameter;
use super::*;
use crate::ir::TextOperation;
use imre_ast::strings::Search;
use ruff_python_ast::CmpOp;

/// Keep the specialized one-argument affix paths, including tuple
/// alternatives, and the forward string cursor used by field scans.
pub(super) fn search_operation(ty: Type, name: &str, call: ast::ExprCall<'_>) -> Option<Search> {
    let n = call.arguments().args().len();
    Some(match name {
        "startswith" if n > 1 => Search::StartsWith,
        "endswith" if n > 1 => Search::EndsWith,
        "find" if ty == Type::Bytes || n > 2 => Search::Find,
        "index" if ty == Type::Bytes || n > 2 => Search::Index,
        "rfind" => Search::RFind,
        "rindex" => Search::RIndex,
        "count" => Search::Count,
        _ => return None,
    })
}

pub(super) fn strip_mode(name: &str) -> Option<u32> {
    match name {
        "strip" => Some(0),
        "lstrip" => Some(1),
        "rstrip" => Some(2),
        _ => None,
    }
}

pub(super) fn split_parameters(optional_sep: Type) -> Vec<Parameter> {
    vec![
        parameter("sep", optional_sep, Some(Expr::absent(optional_sep))),
        parameter("maxsplit", Type::Int, Some(Expr::integer(-1))),
    ]
}

/// A contiguous slice has no fallible stride or user-defined indexing operation.
fn unit_string_slice(value: &Expr) -> bool {
    let ExprKind::Builtin(Builtin::Slice, parts) = &value.kind else {
        return false;
    };
    matches!(parts.as_slice(), [_, _, _, step] if ir::omitted(step)
        || matches!(&step.kind, ExprKind::Present(one) if matches!(&one.kind, ExprKind::Int(n) if n == "1")))
}

/// Evaluates each receiver and its bounds in Python order. An unsliced operand
/// uses omitted bounds, so the runtime can borrow its entire UTF-8 buffer.
pub(super) fn slice_equality(
    types: &Types,
    values: &mut Vec<Expr>,
    ops: &[ast::CmpOp],
) -> Option<Expr> {
    let ([left, right], [op @ (ast::CmpOp::Eq | ast::CmpOp::NotEq)]) = (values.as_slice(), ops)
    else {
        return None;
    };
    if ![left, right]
        .iter()
        .all(|v| matches!(v.ty, Type::Str | Type::StrLiteral(_)))
        || !(unit_string_slice(left) || unit_string_slice(right))
    {
        return None;
    }
    let absent = Expr::absent(types.optional(Type::Int));
    let mut args = Vec::with_capacity(6);
    for value in values.drain(..) {
        if unit_string_slice(&value) {
            let ExprKind::Builtin(_, mut parts) = value.kind else {
                unreachable!()
            };
            parts.pop();
            args.extend(parts);
        } else {
            args.extend([value, absent.clone(), absent.clone()]);
        }
    }
    let equal = Expr {
        ty: Type::Bool,
        kind: ExprKind::Builtin(Builtin::StringSliceEqual, args),
    };
    Some(if *op == ast::CmpOp::NotEq {
        Expr::not(equal)
    } else {
        equal
    })
}

/// Constructs a fixed signature slot for the shared argument binder.
impl Checker<'_> {
    pub(super) fn unicode_character_property(
        &mut self,
        call: ast::ExprCall<'_>,
        property: ir::UnicodeProperty,
    ) -> Result<Expr, String> {
        let name = property.name();
        calls::reject_unpacking(call, self.source)?;
        let (Some([arg]), Some([])) = (
            call.arguments().args().as_array(),
            call.arguments().keywords().as_array(),
        ) else {
            return self.one_positional_error(
                call,
                &format!("unicodedata.{name}"),
                "chr",
                Type::Str,
            );
        };
        let value = Self::string_value(self.evaluated_argument(arg)?);
        self.graph.checked_overload(self.module, call.range());
        if matches!(value.ty, Type::Str | Type::StrLiteral(_)) {
            // chr accepts lone surrogates, which cannot be materialized as native UTF-8.
            // Query these properties directly from the checked ordinal.
            let kind = if matches!(
                property,
                ir::UnicodeProperty::Category | ir::UnicodeProperty::Bidirectional
            ) && let ExprKind::Builtin(Builtin::Chr, ordinal) = value.kind
            {
                ExprKind::Builtin(Builtin::UnicodePropertyOfOrdinal(property), ordinal)
            } else {
                ExprKind::Builtin(
                    Builtin::Text(TextOperation::UnicodeProperty(property)),
                    vec![value],
                )
            };
            return Ok(Expr {
                ty: Type::Str,
                kind,
            });
        }
        let actual = match value.ty {
            Type::None => "None",
            Type::BuiltinClass => "type",
            Type::BytesIO => "_io.BytesIO",
            Type::StringIO => "_io.StringIO",
            Type::TextWrapper => "_io.TextIOWrapper",
            Type::Deque(_) => "collections.deque",
            Type::RegexPattern | Type::RegexBytesPattern => "re.Pattern",
            Type::RegexMatch | Type::RegexBytesMatch => "re.Match",
            Type::Calendar(ir::CalendarType::Date) => "datetime.date",
            Type::Calendar(ir::CalendarType::DateTime) => "datetime.datetime",
            Type::Calendar(ir::CalendarType::Delta) => "datetime.timedelta",
            Type::Calendar(ir::CalendarType::Zone) => "datetime.timezone",
            Type::VarTuple(_) => "tuple",
            ty => self.exact_argument_type_name(ty).ok_or_else(|| {
                error(
                    self.source,
                    &arg,
                    &format!("{name} requires str or an exact argument type"),
                )
            })?,
        };
        let actual = &actual[..actual.floor_char_boundary(50)];
        let message = format!("{name}() argument must be a unicode character, not {actual}");
        Ok(calls::type_error(Type::Str, vec![value], message))
    }

    pub(super) fn unicode_normalize(
        &mut self,
        call: ast::ExprCall<'_>,
        check: bool,
    ) -> Result<Expr, String> {
        calls::reject_unpacking(call, self.source)?;
        let name = if check { "is_normalized" } else { "normalize" };
        let returns = if check { Type::Bool } else { Type::Str };
        let args = &call.arguments();
        let (Some([form, text]), Some([])) = (args.args().as_array(), args.keywords().as_array())
        else {
            let message = if args.keywords().is_empty() {
                format!("{name} expected 2 arguments, got {}", args.args().len())
            } else {
                format!("unicodedata.{name}() takes no keyword arguments")
            };
            return self.positional_argument_error(
                call,
                &["form", "unistr"],
                returns,
                unpacking::string(message),
            );
        };
        self.graph.checked_overload(self.module, call.range());
        let mut scope = calls::ArgumentScope::default();
        let form = self.evaluated_argument(form)?;
        let text = self.evaluated_argument(text)?;
        let [form, text] = [form, text].map(|value| scope.hold(self, Self::string_value(value)));
        for (position, value) in [(1, &form), (2, &text)] {
            if !matches!(value.ty, Type::Str | Type::StrLiteral(_)) {
                let actual = match value.ty {
                    Type::None => "None",
                    ty => self.exact_argument_type_name(ty).ok_or_else(|| {
                        error(
                            self.source,
                            &call,
                            "normalization requires str or an exact argument type",
                        )
                    })?,
                };
                return Ok(scope.finish(calls::type_error(
                    returns,
                    vec![],
                    format!("{name}() argument {position} must be str, not {actual}"),
                )));
            }
        }
        let normalized = Expr {
            ty: Type::Str,
            kind: ExprKind::Builtin(
                Builtin::Text(TextOperation::Normalize),
                vec![form, text.clone()],
            ),
        };
        Ok(scope.finish(if check {
            Expr {
                ty: Type::Bool,
                kind: ExprKind::Compare(vec![normalized, text], vec![CmpOp::Eq]),
            }
        } else {
            normalized
        }))
    }

    /// Keep the optional value rooted through the selected conversion. A cause
    /// lookup, for example, must run exactly once even when it returns None.
    pub(super) fn optional_text(
        &mut self,
        value: Expr,
        at: ast::ExprCall<'_>,
    ) -> Result<Expr, String> {
        let payload = self.types.payload(value.ty).expect("nullable text operand");
        let mut scope = calls::ArgumentScope::default();
        let local = scope.hold(self, value);
        let absent = Expr {
            ty: Type::Bool,
            kind: ExprKind::Builtin(Builtin::IsNone, vec![local.clone()]),
        };
        let present = Expr {
            ty: payload,
            kind: ExprKind::Unwrap(Box::new(local)),
        };
        let present = match payload {
            Type::Str => present,
            Type::Class(_) => self.record_text(present, &at)?,
            _ => self.checked_string(present, at)?,
        };
        Ok(scope.finish(Expr {
            ty: Type::Str,
            kind: ExprKind::Conditional(
                Box::new(absent),
                Box::new(unpacking::string("None")),
                Box::new(present),
            ),
        }))
    }

    pub(super) fn shlex_split(&mut self, call: ast::ExprCall<'_>) -> Result<Expr, String> {
        let flag = |name, value| parameter(name, Type::Bool, Some(Expr::boolean(value)));
        let parameters = [
            parameter("s", self.types.optional(Type::Str), None),
            flag("comments", false),
            flag("posix", true),
        ];
        let args = self.arguments_with(call, &parameters, None, |checker, i, arg| {
            if i == 0 {
                checker.optional_scalar_argument(arg, parameters[i].ty)
            } else {
                checker.expr_expected(arg, parameters[i].ty)
            }
        })?;
        let result = self.types.list(Type::Str);
        Ok(self.ordered_builtin(Builtin::Text(TextOperation::ShlexSplit), result, args))
    }

    pub(super) fn shlex_call(
        &mut self,
        call: ast::ExprCall<'_>,
        operation: Intrinsic,
    ) -> Result<Expr, String> {
        let quote = matches!(operation, Intrinsic::ShlexQuote);
        let name = if quote { "s" } else { "split_command" };
        let source = match (call.arguments().args(), call.arguments().keywords()) {
            (items0, items1)
                if let Some([arg]) = items0.as_array()
                    && let Some([]) = items1.as_array() =>
            {
                arg
            }
            (items0, items1)
                if let Some([]) = items0.as_array()
                    && let Some([kw]) = items1.as_array()
                    && kw.arg().as_deref() == Some(name) =>
            {
                kw.value()
            }
            _ => {
                return Err(error(
                    self.source,
                    &call,
                    &format!("expected one argument {name:?}"),
                ));
            }
        };
        if quote {
            let value = self.expr(source)?;
            self.shlex_quote_value(value, call)
        } else {
            self.join_parts(
                unpacking::string(" "),
                source,
                call,
                stdlib::JoinStyle::Shell,
            )
        }
    }

    /// CPython checks truth before validating the type: every false value quotes as two apostrophes.
    pub(super) fn shlex_quote_value(
        &mut self,
        value: Expr,
        call: ast::ExprCall<'_>,
    ) -> Result<Expr, String> {
        let value = Self::enum_text(value);
        if matches!(value.ty, Type::Str | Type::StrLiteral(_)) {
            return Ok(Expr {
                ty: Type::Str,
                kind: ExprKind::Builtin(Builtin::Text(TextOperation::ShlexQuote), vec![value]),
            });
        }
        if let Some(inner) = self.types.payload(value.ty) {
            let slot = self.hidden(value.ty);
            let local = self.local(slot);
            let absent = Expr {
                ty: Type::Bool,
                kind: ExprKind::Builtin(Builtin::IsNone, vec![local.clone()]),
            };
            let quoted = self.shlex_quote_value(
                Expr {
                    ty: inner,
                    kind: ExprKind::Unwrap(Box::new(local)),
                },
                call,
            )?;
            return Ok(Expr {
                ty: Type::Str,
                kind: ExprKind::Scope {
                    body: vec![Statement::Assign(slot, value)],
                    value: Box::new(Expr {
                        ty: Type::Str,
                        kind: ExprKind::Conditional(
                            Box::new(absent),
                            Box::new(unpacking::string("''")),
                            Box::new(quoted),
                        ),
                    }),
                    clear: vec![slot],
                },
            });
        }
        let name = match value.ty {
            Type::None => "NoneType",
            Type::Bool => "bool",
            Type::Int => "int",
            Type::Float => "float",
            Type::Bytes => "bytes",
            Type::ListInt | Type::List(_) => "list",
            Type::Tuple(_) => "tuple",
            Type::Dict(_) => "dict",
            Type::Set(_) => "set",
            Type::Deque(_) => "deque",
            _ => {
                return Err(error(
                    self.source,
                    &call,
                    "shlex.quote needs a supported concrete argument type",
                ));
            }
        };
        let exception = Expr {
            ty: Type::Exception,
            kind: ExprKind::Exception {
                kind: exception_kind("TypeError").unwrap(),
                message: Some(Box::new(unpacking::string(format!(
                    "expected string object, got '{name}'"
                )))),
            },
        };
        let raised = Expr {
            ty: Type::Str,
            kind: ExprKind::Builtin(Builtin::RaiseException, vec![exception]),
        };
        Ok(Expr {
            ty: Type::Str,
            kind: ExprKind::Conditional(
                Box::new(self.truth_value(value)),
                Box::new(raised),
                Box::new(unpacking::string("''")),
            ),
        })
    }

    /// Bind splitlines and no-argument string methods after evaluating the receiver; an explicit
    /// keepends uses Python truth, including its fallible source-class protocol.
    pub(super) fn splitlines_or_unary_text(
        &mut self,
        receiver: Expr,
        name: &str,
        call: ast::ExprCall<'_>,
    ) -> Result<Expr, String> {
        calls::reject_unpacking(call, self.source)?;
        let split = name == "splitlines";
        let mapping = match name {
            "capitalize" => Some(TextOperation::Capitalize),
            "title" => Some(TextOperation::CaseMap(ir::CaseMapping::Title)),
            "swapcase" => Some(TextOperation::CaseMap(ir::CaseMapping::Swap)),
            "casefold" => Some(TextOperation::CaseMap(ir::CaseMapping::Fold)),
            _ => None,
        };
        let returns = if mapping.is_some() {
            Type::Str
        } else if split {
            self.types.list(Type::Str)
        } else {
            Type::Bool
        };
        let args = &call.arguments();
        let count = args.args().len() + args.keywords().len();
        if count == 0 {
            let kind = if let Some(operation) = mapping {
                ExprKind::Builtin(Builtin::Text(operation), vec![receiver])
            } else if split {
                // Preserve the existing bytes.decode().splitlines() path and
                // direct-iteration fusion for the no-argument method.
                match receiver.kind {
                    _ if let Some(separator) = self.joined_lines.splits.get(&call.range()) => {
                        ExprKind::Builtin(
                            Builtin::JoinedSplitLines,
                            vec![
                                receiver,
                                Expr {
                                    ty: Type::Str,
                                    kind: ExprKind::Str(separator.clone()),
                                },
                            ],
                        )
                    }
                    ExprKind::Builtin(Builtin::Decode, bytes) if !self.graph.plain_native => {
                        ExprKind::Builtin(Builtin::DecodeSplitLines, bytes)
                    }
                    _ => ExprKind::Builtin(Builtin::SplitLines, vec![receiver]),
                }
            } else {
                let predicate = match name {
                    "isalnum" => ir::TextPredicate::Alnum,
                    "isascii" => ir::TextPredicate::Ascii,
                    "isalpha" => ir::TextPredicate::Alpha,
                    "isdecimal" => ir::TextPredicate::Decimal,
                    "isdigit" => ir::TextPredicate::Digit,
                    "isnumeric" => ir::TextPredicate::Numeric,
                    "isspace" => ir::TextPredicate::Space,
                    "islower" => ir::TextPredicate::Lower,
                    "istitle" => ir::TextPredicate::Title,
                    "isupper" => ir::TextPredicate::Upper,
                    _ => unreachable!("resolved text predicate"),
                };
                ExprKind::Builtin(
                    Builtin::Text(TextOperation::Predicate(predicate)),
                    vec![receiver],
                )
            };
            return Ok(Expr { ty: returns, kind });
        }
        // Typeshed overloads splitlines and the case mappings. Their runtime
        // paths check these arguments after evaluating the operands.
        if split || mapping.is_some() {
            self.graph.checked_overload(self.module, call.range());
        }
        if !split {
            for arg in args.args() {
                self.graph.checked_excess_argument(self.module, arg.range());
            }
            self.graph
                .checked_keywords(self.module, args.keywords().iter().map(|node| node.range()));
        }
        if split && count == 1 {
            let flag = match (args.args(), args.keywords()) {
                (items0, items1)
                    if let Some([flag]) = items0.as_array()
                        && let Some([]) = items1.as_array() =>
                {
                    Some(flag)
                }
                (items0, items1)
                    if let Some([]) = items0.as_array()
                        && let Some([kw]) = items1.as_array()
                        && kw.arg().as_deref() == Some("keepends") =>
                {
                    Some(kw.value())
                }
                _ => None,
            };
            if let Some(flag) = flag {
                let value = self.expr(flag)?;
                let keep = self.truth_value(value);
                return Ok(Expr {
                    ty: returns,
                    kind: ExprKind::Builtin(
                        Builtin::Text(TextOperation::SplitLineEnds),
                        vec![receiver, keep],
                    ),
                });
            }
        }
        // Invalid signatures are checked after evaluating all operands, but do
        // not truth-test the would-be option.
        let mut values = vec![receiver];
        for arg in args.args() {
            values.push(self.expr(arg)?);
        }
        for kw in args.keywords() {
            values.push(self.expr(kw.value())?);
        }
        let message = if !split && !args.keywords().is_empty() {
            format!("str.{name}() takes no keyword arguments")
        } else if !split {
            format!("str.{name}() takes no arguments ({count} given)")
        } else if count > 1 {
            let qualifier = if args.args().is_empty() {
                "keyword "
            } else {
                ""
            };
            format!("splitlines() takes at most 1 {qualifier}argument ({count} given)")
        } else {
            format!(
                "splitlines() got an unexpected keyword argument '{}'",
                args.keywords().at(0).arg().as_deref().unwrap()
            )
        };
        Ok(calls::type_error(returns, values, message))
    }

    fn translation_argument(&mut self, argument: ast::Expr<'_>) -> Result<Expr, String> {
        if let ast::ExprKind::Dict(dict) = argument.classify() {
            if dict.items().is_empty() {
                // The empty literal has no observable key/value layout.
                return self.dictionary(dict, Some((Type::Int, Type::Int)), None);
            }
            // Choose the storage before lowering any operands. The ordinary dictionary
            // constructor then still evaluates every key and value once, in source order.
            let scalar = |e: ast::Expr<'_>| {
                if matches!(e.classify(), ast::ExprKind::NoneLiteral(_)) {
                    Some(Type::None)
                } else {
                    self.graph.session.scalar_type(self.module, e)
                }
            };
            let shape = (|| {
                let key = scalar(dict.items().first()?.key?)?;
                if !self.types.hashable_key(key) {
                    return None;
                }
                let mut members = Vec::new();
                let mut nullable = false;
                for item in dict.items() {
                    if scalar(*item.key.as_ref()?)? != key {
                        return None;
                    }
                    let value = scalar(item.value)?;
                    if value == Type::None {
                        nullable = true;
                    } else if !members.contains(&value) {
                        members.push(value);
                    }
                }
                let value = match members.as_slice() {
                    [] => Type::None,
                    [one] => *one,
                    [Type::Str, Type::Int] | [Type::Int, Type::Str] => self.types.string_or_int(),
                    members => self.types.union(members)?,
                };
                Some((
                    key,
                    if nullable {
                        self.types.optional(value)
                    } else {
                        value
                    },
                ))
            })();
            if let Some(shape) = shape {
                return self.dictionary(dict, Some(shape), None);
            }
        }
        self.expr(argument)
    }

    /// Convert the positional-only field width after evaluating the string receiver.
    pub(super) fn zfill(
        &mut self,
        receiver: Expr,
        call: ast::ExprCall<'_>,
        copy: bool,
    ) -> Result<Expr, String> {
        calls::reject_unpacking(call, self.source)?;
        let (Some([width]), Some([])) = (
            call.arguments().args().as_array(),
            call.arguments().keywords().as_array(),
        ) else {
            let error = self.one_positional_error(call, "str.zfill", "width", Type::Str)?;
            self.graph.checked_overload(self.module, call.range());
            return Ok(self.evaluated_receiver(Some(receiver), error));
        };
        let value = self.expr(width)?;
        let size = self.index_word(value, width, false)?;
        self.graph.checked_argument_type(self.module, width.range());
        Ok(Expr {
            ty: Type::Str,
            kind: ExprKind::Builtin(
                Builtin::Text(TextOperation::ZFill { copy }),
                vec![receiver, size],
            ),
        })
    }

    /// Preserve ordinal lookup semantics only for plain tables without Python callbacks.
    pub(super) fn translate_method(
        &mut self,
        source: Expr,
        call: ast::ExprCall<'_>,
    ) -> Result<Expr, String> {
        calls::reject_unpacking(call, self.source)?;
        let args = &call.arguments();
        if let (Some([table]), Some([])) = (args.args().as_array(), args.keywords().as_array()) {
            let value = self.translation_argument(table)?;
            let Some((key, member)) = self.types.mapping(value.ty) else {
                return Err(error(
                    self.source,
                    &table,
                    "str.translate requires an exact plain dictionary",
                ));
            };
            let member = self.types.payload(member).unwrap_or(member);
            if self.types.is_counter(value.ty)
                || self.types.is_default_sequence_dict(value.ty)
                || !matches!(key, Type::Int | Type::Str | Type::Bytes | Type::Tuple(_))
                || matches!(member, Type::StrEnum(_))
            {
                return Err(error(
                    self.source,
                    &table,
                    "unsupported str.translate dictionary layout or missing-key protocol",
                ));
            }
            self.graph.checked_overload(self.module, call.range());
            return Ok(Expr {
                ty: Type::Str,
                kind: ExprKind::Builtin(
                    Builtin::Text(TextOperation::Translate),
                    vec![source, value],
                ),
            });
        }
        self.graph
            .checked_missing_argument(self.module, call.range());
        for kw in args.keywords() {
            if kw.arg().as_deref() == Some("table") {
                self.graph
                    .checked_positional_keyword(self.module, kw.range());
            }
        }
        self.graph
            .checked_keywords(self.module, args.keywords().iter().map(|node| node.range()));
        for extra in args.args().iter().skip(1) {
            self.graph
                .checked_excess_argument(self.module, extra.range());
        }
        let mut values = vec![source];
        for argument in args.args() {
            values.push(self.translation_argument(argument)?);
        }
        for kw in args.keywords() {
            values.push(self.translation_argument(kw.value())?);
        }
        let message = if args.keywords().is_empty() {
            format!(
                "str.translate() takes exactly one argument ({} given)",
                args.args().len()
            )
        } else {
            "str.translate() takes no keyword arguments".into()
        };
        values.push(Expr {
            ty: Type::Exception,
            kind: ExprKind::Exception {
                kind: exception_kind("TypeError").unwrap(),
                message: Some(Box::new(unpacking::string(message))),
            },
        });
        Ok(Expr {
            ty: Type::Str,
            kind: ExprKind::Builtin(Builtin::RaiseException, values),
        })
    }

    pub(super) fn search_method(
        &mut self,
        receiver: Expr,
        op: Search,
        call: ast::ExprCall<'_>,
    ) -> Result<Expr, String> {
        self.reject_builtin_keywords(call)?;
        let Some(([sub], bounds)) = call.arguments().args().split_first_chunk() else {
            return Err(error(self.source, &call, "search requires a substring"));
        };
        if bounds.len() > 2 {
            return Err(error(
                self.source,
                &call,
                "search accepts at most two bounds",
            ));
        }
        let bytes = receiver.ty == Type::Bytes;
        let receiver = if bytes {
            receiver
        } else {
            Self::string_value(receiver)
        };
        let needle = if bytes && !op.is_affix() {
            let value = self.expr(sub)?;
            match value.ty {
                Type::Bytes | Type::Int => value,
                Type::Bool => Expr {
                    ty: Type::Int,
                    kind: ExprKind::Builtin(Builtin::Int(None), vec![value]),
                },
                _ => {
                    return Err(error(
                        self.source,
                        &sub,
                        "bytes search expects bytes or an integer",
                    ));
                }
            }
        } else {
            self.expr_expected(sub, receiver.ty)?
        };
        let mut args = vec![receiver, needle];
        let optional = self.types.optional(Type::Int);
        for bound in bounds {
            args.push(self.optional_scalar_argument(bound, optional)?);
        }
        Ok(Expr {
            ty: if op.is_affix() { Type::Bool } else { Type::Int },
            kind: ExprKind::Builtin(Builtin::Text(TextOperation::Search(op)), args),
        })
    }

    /// Both arguments may be independently selected str/bytes unions.
    /// Evaluate both in order and branch only on the stored values. CPython
    /// raises on mismatched kinds even when the prefix or suffix is empty.
    pub(super) fn union_affix(
        &mut self,
        receiver: Expr,
        argument: Expr,
        name: &str,
        at: &impl Ranged,
    ) -> Result<Expr, String> {
        let accepts = |ty| {
            matches!(ty, Type::Str | Type::StrLiteral(_) | Type::Bytes)
                || self.types.is_text_bytes_union(ty)
        };
        if !accepts(receiver.ty) || !accepts(argument.ty) {
            return Err(error(
                self.source,
                at,
                "a dynamic affix requires str or bytes operands",
            ));
        }
        let mut scope = calls::ArgumentScope::default();
        let text = scope.hold(self, receiver);
        let affix = scope.hold(self, argument);
        let suffix = name == "endswith";
        let check = |text: Expr, affix: Expr| {
            let bytes = text.ty == Type::Bytes;
            if bytes != (affix.ty == Type::Bytes) {
                let (expected, actual) = if bytes {
                    ("bytes", "str")
                } else {
                    ("str", "bytes")
                };
                return calls::type_error(
                    Type::Bool,
                    vec![text, affix],
                    format!(
                        "{name} first arg must be {expected} or a tuple of {expected}, not {actual}"
                    ),
                );
            }
            let op = if bytes {
                Builtin::BytesAffix { suffix }
            } else {
                Builtin::Text(if suffix {
                    TextOperation::EndsWith
                } else {
                    TextOperation::StartsWith
                })
            };
            Expr {
                ty: Type::Bool,
                kind: ExprKind::Builtin(
                    op,
                    vec![Self::string_value(text), Self::string_value(affix)],
                ),
            }
        };
        let select = |checker: &mut Self, text: Expr| {
            let value = checker
                .map_protocol_arms(&affix, at, name, |_, arm| Ok(check(text.clone(), arm)))?;
            Ok(value.unwrap_or_else(|| check(text, affix.clone())))
        };
        let result = match self.map_protocol_arms(&text, at, name, select)? {
            Some(value) => value,
            None => select(self, text)?,
        };
        Ok(scope.finish(result))
    }

    /// Checks the bounded native signatures while retaining source evaluation order.
    pub(super) fn text_method(
        &mut self,
        receiver: Expr,
        name: &str,
        call: ast::ExprCall<'_>,
    ) -> Result<Expr, String> {
        if matches!(name, "startswith" | "endswith")
            && call.arguments().keywords().is_empty()
            && let Some([argument]) = call.arguments().args().as_array()
        {
            let affix = self.expr(argument)?;
            if self.types.is_text_bytes_union(affix.ty) {
                return self.union_affix(receiver, affix, name, &argument);
            }
            let op = if name == "startswith" {
                TextOperation::StartsWith
            } else {
                TextOperation::EndsWith
            };
            let check = |text, affix| Expr {
                ty: Type::Bool,
                kind: ExprKind::Builtin(Builtin::Text(op), vec![text, affix]),
            };
            let Some(types) = self.types.fields(affix.ty) else {
                return Ok(check(receiver, self.coerce(affix, Type::Str, &argument)?));
            };
            if !types
                .iter()
                .all(|ty| matches!(ty, Type::Str | Type::StrLiteral(_)))
            {
                return Err(error(
                    self.source,
                    &argument,
                    "prefix or suffix tuple elements must be str",
                ));
            }
            let text = self.hidden(receiver.ty);
            let mut body = vec![Statement::Assign(text, receiver)];
            let mut clear = vec![text];
            let affixes = if let ExprKind::Tuple(values) = &affix.kind
                && values
                    .iter()
                    .all(|value| matches!(value.kind, ExprKind::Str(_)))
            {
                values.clone()
            } else {
                let tuple = self.hidden(affix.ty);
                body.push(Statement::Assign(tuple, affix));
                clear.insert(0, tuple);
                types
                    .iter()
                    .enumerate()
                    .map(|(i, &ty)| Expr {
                        ty,
                        kind: ExprKind::Field(Box::new(self.local(tuple)), i),
                    })
                    .collect()
            };
            let matches = affixes
                .into_iter()
                .map(|affix| check(self.local(text), affix))
                .collect::<Vec<_>>();
            let kind = if matches.is_empty() {
                ExprKind::Bool(false)
            } else {
                ExprKind::Boolean(false, matches)
            };
            return Ok(Expr {
                ty: Type::Bool,
                kind: ExprKind::Scope {
                    body,
                    value: Box::new(Expr {
                        ty: Type::Bool,
                        kind,
                    }),
                    clear,
                },
            });
        }
        // Existing infallible entry points avoid a pending-error check for these
        // common signatures, whose arguments cannot request an invalid split.
        if call.arguments().args().is_empty()
            && call.arguments().keywords().is_empty()
            && matches!(name, "split" | "rstrip")
        {
            return Ok(Expr {
                ty: if name == "split" {
                    self.types.list(Type::Str)
                } else {
                    Type::Str
                },
                kind: ExprKind::Builtin(
                    if name == "split" {
                        Builtin::Split
                    } else {
                        Builtin::RStrip
                    },
                    vec![receiver],
                ),
            });
        }
        let (operation, returns, parameters) = self
            .text_signature(name, call)
            .expect("only supported text methods reach this binder");
        let arguments =
            self.arguments_with(call, &parameters, Some(receiver), |checker, i, arg| {
                let parameter = &parameters[i];
                if matches!(name, "find" | "index") && parameter.name == "start" {
                    let bound = checker.optional_scalar_argument(arg, parameter.ty)?;
                    // An Int is already the nonzero word accepted by the search ABI.
                    Ok(match bound.kind {
                        ExprKind::Present(value) if value.ty == Type::Int => *value,
                        _ => bound,
                    })
                } else {
                    checker.direct_argument(arg, parameter.ty, parameter.sign_only)
                }
            })?;
        Ok(self.ordered_builtin(Builtin::Text(operation), returns, arguments))
    }

    pub(super) fn text_signature(
        &self,
        name: &str,
        call: ast::ExprCall<'_>,
    ) -> Option<(TextOperation, Type, Vec<calls::Parameter>)> {
        use ParameterKind::PositionalOnly;
        let optional_string = self.types.optional(Type::Str);
        Some(match name {
            "lower" => (TextOperation::Lower, Type::Str, vec![]),
            "upper" => (TextOperation::Upper, Type::Str, vec![]),
            "split" | "rsplit" => (
                TextOperation::Split {
                    reverse: name == "rsplit",
                    private: false,
                },
                self.types.list(Type::Str),
                split_parameters(optional_string),
            ),
            _ if let Some(mode) = strip_mode(name) => (
                TextOperation::Strip(mode),
                Type::Str,
                if call.arguments().is_empty() {
                    vec![]
                } else {
                    vec![PositionalOnly.parameter("chars", optional_string, None)]
                },
            ),
            "startswith" | "endswith" => (
                if name == "startswith" {
                    TextOperation::StartsWith
                } else {
                    TextOperation::EndsWith
                },
                Type::Bool,
                vec![PositionalOnly.parameter(
                    if name == "startswith" {
                        "prefix"
                    } else {
                        "suffix"
                    },
                    Type::Str,
                    None,
                )],
            ),
            "find" | "index" => {
                let mut parameters = vec![PositionalOnly.parameter("sub", Type::Str, None)];
                if !matches!(call.arguments().args().as_array(), Some([sub]) if !sub.is_starred_expr())
                    || !call.arguments().keywords().is_empty()
                {
                    let start = self.types.optional(Type::Int);
                    parameters.push(PositionalOnly.parameter(
                        "start",
                        start,
                        Some(Expr::absent(start)),
                    ));
                }
                let op = if name == "index" {
                    TextOperation::Index
                } else {
                    TextOperation::Find
                };
                (op, Type::Int, parameters)
            }
            "partition" | "rpartition" => (
                TextOperation::Partition {
                    reverse: name == "rpartition",
                },
                self.types.tuple(vec![Type::Str; 3]),
                vec![PositionalOnly.parameter("sep", Type::Str, None)],
            ),
            _ => return None,
        })
    }

    /// Check each conditional arm in context and convert it to the requested scalar.
    fn optional_scalar_argument(
        &mut self,
        node: ast::Expr<'_>,
        optional: Type,
    ) -> Result<Expr, String> {
        if let ast::ExprKind::If(branch) = node.classify() {
            let value = self.conditional_with(branch, false, |checker, arm| {
                checker.optional_scalar_argument(arm, optional)
            })?;
            return self.coerce(value, optional, &node);
        }
        let scalar = self.types.payload(optional).unwrap();
        let value = self.expr_expected_if(node, optional, |checker, ty| {
            Self::scalar_conversion(checker.types.payload(ty).unwrap_or(ty), scalar).is_some()
        })?;
        let value = self.optional_scalar_value(value, scalar, node)?;
        self.coerce(value, optional, &node)
    }

    /// A fixed string can enter the source body. Exact non-string layouts fail
    /// before the first split, after evaluating the supplied value.
    pub(super) fn dedent_text(&mut self, value: Expr, site: ast::Expr<'_>) -> Result<Expr, String> {
        let name = match value.ty {
            Type::None => "NoneType",
            Type::Int => "int",
            Type::Bool => "bool",
            Type::Float => "float",
            Type::Bytes => "bytes",
            Type::List(_) | Type::ListInt | Type::ByteOutput => "list",
            Type::Dict(_) => "dict",
            Type::Set(_) => "set",
            Type::Tuple(_) => "tuple",
            _ => return self.coerce(value, Type::Str, &site),
        };
        let exception = Expr {
            ty: Type::Exception,
            kind: ExprKind::Exception {
                kind: exception_kind("TypeError").unwrap(),
                message: Some(Box::new(unpacking::string(format!(
                    "expected str object, not '{name}'"
                )))),
            },
        };
        let held = self.hidden(value.ty);
        let cause = Expr::absent(self.types.optional(Type::Exception));
        Ok(Expr::scope(
            vec![
                Statement::Assign(held, value),
                Statement::raise_at(exception, Some(cause), None),
            ],
            unpacking::string(""),
            vec![held],
        ))
    }
}

#[cfg(test)]
mod tests {
    use crate::{CompileOptions, compile};

    #[test]
    fn compare_only_contiguous_exact_string_slices() {
        for (expression, fused) in [
            ("a[lo:hi] == b", true),
            ("a != b[lo:hi:1]", true),
            ("a[:hi] == b[lo:]", true),
            ("a[::lo] == b", false),
            ("a[::-1] != b", false),
            ("a[:hi] == b == a", false),
            ("a[:hi] < b", false),
        ] {
            let source = format!(
                "def check(a: str, b: str, lo: int, hi: int) -> bool:\n    return {expression}\n"
            );
            let llvm = compile(&source, &CompileOptions::default()).unwrap();
            assert_eq!(
                llvm.contains("call i32 @imre_str_slice_equal("),
                fused,
                "{expression}"
            );
        }
        let source = "def check(a: bytes, b: bytes) -> bool:\n    return a[:2] == b\n";
        let llvm = compile(source, &CompileOptions::default()).unwrap();
        assert!(!llvm.contains("call i32 @imre_str_slice_equal("));
    }
}
