//! Nominal member identity and the finite set of values accepted by a match.

use super::*;
use ruff_python_ast::CmpOp;

fn member_value(classes: &Classes, class: usize, name: &str) -> Option<Expr> {
    let members = classes.definitions[class].enum_members.as_ref()?;
    let &member = members.names.get(name)?;
    Some(Expr {
        ty: classes.instance(class),
        kind: ExprKind::Builtin(Builtin::StrEnumMember { class, member }, Vec::new()),
    })
}

/// A default may read a member directly or through one stable local or
/// imported alias. The class itself must be the exact earlier declaration.
pub(super) fn member_default(
    graph: &SourceGraph,
    module: ModuleId,
    classes: &Classes,
    expression: ast::Expr<'_>,
) -> Option<Expr> {
    let (owner, value) = if expression.is_name_expr() {
        graph.captured_initializer(module, expression)?
    } else {
        (module, expression)
    };
    let attr = value.as_attribute_expr()?;
    let Binding::Definition(id) = graph.resolve(owner, attr.value())? else {
        return None;
    };
    if !graph.session.captures_class(owner, attr.value(), id) {
        return None;
    }
    member_value(classes, *classes.ids.get(&id)?, attr.attr().as_str())
}

impl Checker<'_> {
    pub(super) fn assert_never(
        &mut self,
        call: ast::ExprCall<'_>,
        exhausted_pair: bool,
    ) -> Result<Statement, String> {
        let Some([arg]) = call.arguments().args().as_array() else {
            return Err(error(
                self.source,
                &call,
                "assert_never requires one exhausted argument",
            ));
        };
        let val = self.expr(arg)?;
        let enum_local = matches!(arg.classify(), ast::ExprKind::Name(name) if self.names.contains_key(name.id()))
            && (matches!(
                self.types.payload(val.ty).unwrap_or(val.ty),
                Type::StrEnum(_)
            ));
        if !call.arguments().keywords().is_empty() || !(enum_local || exhausted_pair) {
            return Err(error(
                self.source,
                &call,
                "assert_never requires a StrEnum local or an exhausted boolean pair",
            ));
        }
        // A finally suite also receives pending returns, breaks and exceptions.
        // ty's ordinary fallthrough narrowing does not cover all those entries.
        if self.in_finally {
            return Err(error(
                self.source,
                &call,
                "assert_never inside finally is unsupported",
            ));
        }
        if !exhausted_pair && !self.graph.session.is_never(self.module, arg) {
            return Err(error(
                self.source,
                &arg,
                "assert_never requires an exhausted StrEnum domain",
            ));
        }

        // Keep the defensive Python exception even when the checker proves the
        // argument uninhabited. typing truncates repr at 100 Unicode code points.
        let repr = Expr {
            ty: Type::Str,
            kind: ExprKind::Builtin(Builtin::Repr, vec![val]),
        };
        let slot = self.hidden(Type::Str);
        let limit = Expr::integer(100);
        let index_type = self.types.optional(Type::Int);
        let absent = self.coerce(Expr::none(), index_type, &call)?;
        let stop = self.coerce(limit.clone(), index_type, &call)?;
        let len = Expr {
            ty: Type::Int,
            kind: ExprKind::Builtin(Builtin::Len, vec![self.local(slot)]),
        };
        let prefix = Expr {
            ty: Type::Str,
            kind: ExprKind::Builtin(
                Builtin::Slice,
                vec![self.local(slot), absent.clone(), stop, absent],
            ),
        };
        let clipped = Expr {
            ty: Type::Str,
            kind: ExprKind::Conditional(
                Box::new(pipelines::compare(Compare::Greater, len, limit)),
                Box::new(unpacking::concat(prefix, unpacking::string("..."))),
                Box::new(self.local(slot)),
            ),
        };
        let message = Expr {
            ty: Type::Str,
            kind: ExprKind::Scope {
                body: vec![Statement::Assign(slot, repr)],
                value: Box::new(unpacking::concat(
                    unpacking::string("Expected code to be unreachable, but got: "),
                    clipped,
                )),
                clear: vec![slot],
            },
        };
        Ok(Statement::raise(Expr {
            ty: Type::Exception,
            kind: ExprKind::Exception {
                kind: exception_kind("AssertionError").unwrap(),
                message: Some(Box::new(message)),
            },
        }))
    }

    pub(super) fn enum_member(&self, class: usize, name: &str) -> Option<Expr> {
        member_value(self.classes.declarations, class, name)
    }

    /// A direct iterator can read the sealed enum without exposing a mutable mapping.
    /// Enum iteration visits distinct values; __members__.values() also visits aliases.
    pub(super) fn enum_iteration(&self, expression: ast::Expr<'_>) -> Option<Iteration> {
        let (class, aliases) = if let ast::ExprKind::Call(call) = expression.classify() {
            let ast::ExprKind::Attribute(values) = call.func().classify() else {
                return None;
            };
            let ast::ExprKind::Attribute(members) = values.value().classify() else {
                return None;
            };
            if !call.arguments().is_empty()
                || values.attr().as_str() != "values"
                || members.attr().as_str() != "__members__"
            {
                return None;
            }
            (self.class_reference(members.value())?, true)
        } else {
            (self.class_reference(expression)?, false)
        };
        let members = self.classes.declarations.definitions[class]
            .enum_members
            .as_ref()?;
        let ty = self.classes.declarations.instance(class);
        let member = |member| Expr {
            ty,
            kind: ExprKind::Builtin(Builtin::StrEnumMember { class, member }, vec![]),
        };
        let values = if aliases {
            members
                .declared
                .iter()
                .map(|name| member(members.names[name]))
                .collect()
        } else {
            (0..members.values.len()).map(member).collect()
        };
        Some(Iteration::Container {
            iterable: Expr {
                ty: self.types.list(ty),
                kind: ExprKind::List(values),
            },
            items: false,
        })
    }

    /// Only this subscript sees the temporary mapping. Aliases retain their canonical tags.
    pub(super) fn enum_name_lookup(
        &mut self,
        sub: ast::ExprSubscript<'_>,
    ) -> Result<Option<Expr>, String> {
        let Some(class) = self.class_reference(sub.value()) else {
            return Ok(None);
        };
        let Some(members) = &self.classes.declarations.definitions[class].enum_members else {
            return Ok(None);
        };
        let ty = self.classes.declarations.instance(class);
        if let ast::ExprKind::StringLiteral(name) = sub.slice().classify()
            && let Some(member) = self.enum_member(class, name.value().to_str())
        {
            return Ok(Some(member));
        }
        let entries = members
            .declared
            .iter()
            .map(|name| {
                (
                    unpacking::string(name),
                    self.enum_member(class, name).unwrap(),
                )
            })
            .collect();
        let mapping = Expr {
            ty: self.types.dict(Type::Str, ty),
            kind: ExprKind::dict_pairs(entries),
        };
        let key = self.expr_expected(sub.slice(), Type::Str)?;
        Ok(Some(Expr {
            ty,
            kind: ExprKind::Builtin(Builtin::DictGet, vec![mapping, key]),
        }))
    }

    pub(super) fn qualified_member(&self, value: ast::Expr<'_>) -> Option<Expr> {
        let ast::ExprKind::Attribute(attr) = value.classify() else {
            return None;
        };
        self.enum_member(self.class_reference(attr.value())?, attr.attr().as_str())
    }

    pub(super) fn enum_integer(value: Expr) -> Expr {
        if matches!(value.ty, Type::IntEnum(_)) {
            Expr {
                ty: Type::Int,
                kind: ExprKind::Builtin(Builtin::IntEnumValue, vec![value]),
            }
        } else {
            value
        }
    }

    /// Select the conversion for an operation that observes a scalar value.
    pub(super) fn scalar_conversion(from: Type, to: Type) -> Option<fn(Expr) -> Expr> {
        match (from, to) {
            (Type::Bool, Type::Int) => Some(|value| Expr {
                ty: Type::Int,
                kind: ExprKind::Builtin(Builtin::Int(None), vec![value]),
            }),
            (Type::IntEnum(_), Type::Int) => Some(Self::enum_integer),
            (Type::StrEnum(_), Type::Str) => Some(Self::enum_text),
            _ => None,
        }
    }

    /// Convert a present scalar and preserve None, evaluating the operand once.
    pub(super) fn optional_scalar_value(
        &mut self,
        value: Expr,
        scalar: Type,
        node: ast::Expr<'_>,
    ) -> Result<Expr, String> {
        let payload = self.types.payload(value.ty);
        let Some(convert) = Self::scalar_conversion(payload.unwrap_or(value.ty), scalar) else {
            return Ok(value);
        };
        if payload.is_none() {
            return Ok(convert(value));
        }
        let (slot, is_none, none, member) = self.protocol_alternatives(value.ty).unwrap();
        let optional = self.types.optional(scalar);
        let absent = self.coerce(none, optional, &node)?;
        let present = self.coerce(convert(member), optional, &node)?;
        Ok(Expr {
            ty: optional,
            kind: ExprKind::Scope {
                body: vec![Statement::Assign(slot, value)],
                value: Box::new(Expr {
                    ty: optional,
                    kind: ExprKind::Conditional(
                        Box::new(is_none),
                        Box::new(absent),
                        Box::new(present),
                    ),
                }),
                clear: vec![slot],
            },
        })
    }

    pub(super) fn enum_text(value: Expr) -> Expr {
        if matches!(value.ty, Type::StrEnum(_)) {
            Expr {
                ty: Type::Str,
                kind: ExprKind::Builtin(Builtin::StrEnumValue, vec![value]),
            }
        } else {
            value
        }
    }

    /// Only use where the operation observes string contents, never nominal identity.
    pub(super) fn string_value(value: Expr) -> Expr {
        if matches!(value.ty, Type::StrLiteral(_)) {
            literals::view(value, Type::Str)
        } else {
            Self::enum_text(value)
        }
    }

    /// The operand order and polarity used by both expression lowering and flow narrowing.
    pub(super) fn identity_test<'n>(
        &self,
        test: ast::Expr<'n>,
    ) -> Option<(ast::Expr<'n>, ast::CmpOp, ast::Expr<'n>)> {
        match test.classify() {
            ast::ExprKind::Compare(compare) => {
                let (left, op @ (ast::CmpOp::Is | ast::CmpOp::IsNot), right) =
                    compare.as_single()?
                else {
                    return None;
                };
                Some((left, op, right))
            }
            ast::ExprKind::Call(call) => {
                let Binding::Intrinsic(Intrinsic::Named(name)) = self.resolve(call.func())? else {
                    return None;
                };
                self.operator_identity_call(call, name)
            }
            _ => None,
        }
    }

    pub(super) fn operator_identity_call<'n>(
        &self,
        call: ast::ExprCall<'n>,
        name: &str,
    ) -> Option<(ast::Expr<'n>, ast::CmpOp, ast::Expr<'n>)> {
        let (member, op) = match name {
            "operator.is_" => ("is_", ast::CmpOp::Is),
            "operator.is_not" => ("is_not", ast::CmpOp::IsNot),
            _ => return None,
        };
        let [left, right] = call.arguments().args().as_array()?;
        (call.arguments().keywords().is_empty()
            && ["operator", "_operator"].into_iter().any(|owner| {
                self.graph
                    .session
                    .is_stdlib_function(self.module, call.func(), owner, member)
            }))
        .then_some((left, op, right))
    }

    pub(super) fn identity_comparison(
        &mut self,
        left: ast::Expr<'_>,
        right: ast::Expr<'_>,
        op: ast::CmpOp,
        node: &impl Ranged,
    ) -> Result<Expr, String> {
        if let Some((value, class)) = self.exact_object_type(left, right) {
            let value = self.expr(value)?;
            let predicate = match (class, value.ty) {
                (ty_python_semantic::types::KnownClass::Str, Type::ObjectValue) => {
                    Builtin::IsInstance(vec![ir::InstanceType::ExactText])
                }
                (
                    ty_python_semantic::types::KnownClass::Tuple,
                    Type::ObjectValue | Type::VarTuple(_) | Type::Tuple(_),
                ) => Builtin::IsExactTuple,
                _ => {
                    return Err(error(
                        self.source,
                        node,
                        "unsupported value layout for an exact type comparison",
                    ));
                }
            };
            let test = Expr {
                ty: Type::Bool,
                kind: ExprKind::Builtin(predicate, vec![value]),
            };
            return Ok(if op == ast::CmpOp::Is {
                test
            } else {
                Expr::not(test)
            });
        }
        let classes = (self.class_reference(left), self.class_reference(right));
        if let (Some(left), Some(right)) = classes {
            return Ok(Expr::boolean((left == right) == (op == ast::CmpOp::Is)));
        }
        if let (ast::ExprKind::NoneLiteral(_), value) | (value, ast::ExprKind::NoneLiteral(_)) =
            (left.classify(), right.classify())
        {
            if let Some(test) = self.weak_presence_test(value.view(), op)? {
                return Ok(test);
            }
            return Ok(Self::identity_is_none(self.expr(value.view())?, op));
        }
        if let Some(value) = self.context_missing_test(left, right, op == ast::CmpOp::IsNot)? {
            return Ok(value);
        }
        let (left, right) = match classes {
            (Some(class), None) | (None, Some(class)) => {
                let class_first = classes.0.is_some();
                let (literal, other) = if class_first {
                    (left, right)
                } else {
                    (right, left)
                };
                let other = self.expr(other)?;
                let value = if self.types.class_selector(other.ty) {
                    self.record_class_object(class)
                } else if let Some(base) = self.types.constructor_base(other.ty) {
                    self.record_constructor_value(class, base, other.ty, literal)?
                } else {
                    self.expr(literal)?
                };
                if class_first {
                    (value, other)
                } else {
                    (other, value)
                }
            }
            _ => (self.expr(left)?, self.expr(right)?),
        };
        self.identity_values(left, right, op, node)
    }

    pub(super) fn identity_is_none(value: Expr, op: ast::CmpOp) -> Expr {
        let mut result = Expr {
            ty: Type::Bool,
            kind: match value.kind {
                ExprKind::Builtin(
                    Builtin::RegexCapture {
                        operation: RegexCapture::Group,
                        known,
                    },
                    args,
                ) => ExprKind::Builtin(
                    Builtin::RegexCapture {
                        operation: RegexCapture::Absent,
                        known,
                    },
                    args,
                ),
                _ if value.ty == python_ast::FIELD => ExprKind::Builtin(
                    Builtin::PythonAst(imre_ast::python_ast::AstOp::IsNone),
                    vec![value],
                ),
                _ if matches!(value.ty, Type::Document(_)) => {
                    ExprKind::Builtin(Builtin::Document(ir::DocumentOp::IsNull), vec![value])
                }
                _ if value.ty == Type::ObjectValue => ExprKind::Builtin(
                    Builtin::ExceptionFieldIdentity { reversed: false },
                    vec![value, Expr::none()],
                ),
                _ => ExprKind::Builtin(Builtin::IsNone, vec![value]),
            },
        };
        if op == ast::CmpOp::IsNot {
            result = Expr::not(result);
        }
        result
    }

    /// Compare the original typed operands, including their stable storage identities.
    pub(super) fn identity_values(
        &mut self,
        left: Expr,
        right: Expr,
        op: ast::CmpOp,
        node: &impl Ranged,
    ) -> Result<Expr, String> {
        if matches!(
            (left.ty, right.ty),
            (Type::WeakProxy(_), Type::WeakProxy(_) | Type::Class(_))
                | (Type::Class(_), Type::WeakProxy(_))
        ) {
            return Ok(Self::identity_result(
                vec![left, right],
                op == ast::CmpOp::IsNot,
            ));
        }
        if left.ty == Type::SourceModule && right.ty == Type::SourceModule {
            return Ok(Self::identity_result(
                vec![left, right],
                op == ast::CmpOp::IsNot,
            ));
        }
        let ast = python_ast::tree(imre_ast::python_ast::Kind::Ast);
        if self.types.syntax_subtype(left.ty, ast) && self.types.syntax_subtype(right.ty, ast) {
            let same = python_ast::operation(
                imre_ast::python_ast::AstOp::Same,
                Type::Bool,
                vec![left, right],
            );
            return Ok(if op == ast::CmpOp::IsNot {
                Expr::not(same)
            } else {
                same
            });
        }
        if self.types.is_url_split_result(left.ty) || self.types.is_url_split_result(right.ty) {
            return Err(self.unsupported_builtin("urllib.parse.urlsplit result identity", node));
        }
        let (left, right) =
            if self.types.class_selector(left.ty) || self.types.class_selector(right.ty) {
                (self.class_object_view(left), self.class_object_view(right))
            } else {
                (left, right)
            };
        // An erased value may contain a function. Comparing against a
        // specific callable only needs its stable record address, never
        // a projection or an invocation through an inferred signature.
        let is_function = |ty| matches!(ty, Type::FunctionValue | Type::Callable(_));
        let (left, right) = if is_function(right.ty)
            && self.types.payload(left.ty) == Some(Type::ObjectValue)
        {
            (left.into_object_value(), right)
        } else if is_function(left.ty) && self.types.payload(right.ty) == Some(Type::ObjectValue) {
            (left, right.into_object_value())
        } else {
            (left, right)
        };
        let operands = [&left, &right];
        let tuple = |e: &Expr| {
            matches!(e.ty, Type::Tuple(_))
                || matches!(
                    e.kind,
                    ExprKind::Builtin(Builtin::ExceptionArgs | Builtin::ImportErrorField(0), _)
                )
                // A named exception projects its positional tuple from the
                // compiler-owned hidden field. An arbitrary object field is
                // not evidence that either identity operand is a tuple.
                || matches!(&e.kind, ExprKind::Field(owner, index)
                    if matches!(owner.ty, Type::Class(class)
                        if self.classes.declarations.definitions[class].fields
                            .get(*index).is_some_and(|field| field.name == crate::classes::EXCEPTION_ARGS_SLOT)))
                || matches!(&e.kind, ExprKind::Builtin(Builtin::BoxValue, args)
                    if matches!(args.as_slice(), [value] if matches!(value.ty, Type::Tuple(_))))
        };
        if operands.iter().any(|e| e.ty == Type::ObjectValue)
            && operands
                .iter()
                .all(|e| matches!(e.ty, Type::ObjectValue | Type::Tuple(_)))
            && operands.iter().any(|e| tuple(e))
        {
            // One proven tuple rules out unsupported scalar identity, even when
            // the other operand is an alias stored through a general object view.
            let same = Expr {
                ty: Type::Bool,
                kind: ExprKind::Builtin(
                    Builtin::ExceptionTupleIdentity,
                    vec![left.into_object_value(), right.into_object_value()],
                ),
            };
            return Ok(if op == ast::CmpOp::IsNot {
                Expr::not(same)
            } else {
                same
            });
        }
        // A boxed bool is identified by its exact kind and singleton bit.
        // The field comparison checks both, preserving operand evaluation
        // order without invoking equality or asking for truthiness.
        let stable_identity = |ty| {
            matches!(
                ty,
                Type::Bool
                    | Type::Enum(_)
                    | Type::Str
                    | Type::StrLiteral(_)
                    | Type::Bytes
                    | Type::ListInt
                    | Type::List(_)
                    | Type::PlainObject
                    | Type::Cursor(_)
                    | Type::BytesIO
                    | Type::StringIO
            )
        };
        let identity = match (left.ty, right.ty) {
            (data, Type::Enum(_)) if self.types.value_callback(data).is_some() => {
                Some(Builtin::ExceptionFieldIdentity { reversed: false })
            }
            (Type::Enum(_), data) if self.types.value_callback(data).is_some() => {
                Some(Builtin::ExceptionFieldIdentity { reversed: true })
            }
            (Type::ObjectValue, ty) if stable_identity(ty) || is_function(ty) => {
                Some(Builtin::ExceptionFieldIdentity { reversed: false })
            }
            (ty, Type::ObjectValue) if stable_identity(ty) || is_function(ty) => {
                Some(Builtin::ExceptionFieldIdentity { reversed: true })
            }
            (Type::ObjectValue, Type::Class(class))
                if self.object_value_supported(Type::Class(class)) =>
            {
                Some(Builtin::ObjectRecordIdentity {
                    class,
                    reversed: false,
                })
            }
            (Type::Class(class), Type::ObjectValue)
                if self.object_value_supported(Type::Class(class)) =>
            {
                Some(Builtin::ObjectRecordIdentity {
                    class,
                    reversed: true,
                })
            }
            _ => None,
        };
        if let Some(identity) = identity {
            let same = Expr {
                ty: Type::Bool,
                kind: ExprKind::Builtin(identity, vec![left, right]),
            };
            return Ok(if op == ast::CmpOp::IsNot {
                Expr::not(same)
            } else {
                same
            });
        }
        if [left.ty, right.ty]
            .iter()
            .all(|t| matches!(t, Type::RegexPattern | Type::RegexBytesPattern))
        {
            return Ok(Self::identity_result(
                vec![left, right],
                op == ast::CmpOp::IsNot,
            ));
        }
        if [left.ty, right.ty].iter().all(|t| {
            matches!(
                t,
                Type::FunctionRef | Type::FunctionValue | Type::Callable(_) | Type::OverloadStub
            )
        }) {
            return Ok(Self::identity_result(
                vec![left, right],
                op == ast::CmpOp::IsNot,
            ));
        }
        // A comparison with a bool singleton only observes whether the other
        // operand is that same singleton; integer object identity is irrelevant.
        if let Some(union) = [left.ty, right.ty]
            .into_iter()
            .find(|&ty| self.types.is_bool_or_int(ty))
            && (left.ty == Type::Bool || right.ty == Type::Bool)
        {
            return Ok(Self::identity_result(
                vec![
                    self.coerce(left, union, node)?,
                    self.coerce(right, union, node)?,
                ],
                op == ast::CmpOp::IsNot,
            ));
        }
        // A bool singleton can also be stored behind optional presence
        // or a tagged union. Do not equate an absent value with False or
        // widen Literal[False] to accept True at a call boundary.
        if left.ty.is_bool() != right.ty.is_bool() {
            let index = usize::from(left.ty.is_bool());
            let stored = [left.ty, right.ty][index];
            let payload = self.types.payload(stored).unwrap_or(stored);
            let boolean = if payload.is_bool() {
                Some(payload)
            } else {
                self.types
                    .members(payload)
                    .and_then(|members| members.into_iter().find(|ty| ty.is_bool()))
            };
            if let Some(ty) = boolean {
                return Ok(self.compare_member(vec![left, right], index, ty, op));
            }
        }
        // Static module lists and empty tuples each have a single identity.
        let identical = if let (Some(a), Some(b)) = (
            self.types.static_list_name(left.ty),
            self.types.static_list_name(right.ty),
        ) {
            Some(a == b)
        } else if [left.ty, right.ty] == [self.types.tuple(Vec::new()); 2] {
            Some(true)
        } else if matches!(
            (left.ty, right.ty),
            (Type::Bool, Type::Int) | (Type::Int, Type::Bool)
        ) {
            Some(false)
        } else {
            None
        };
        if let Some(identical) = identical {
            return Ok(Expr {
                ty: Type::Bool,
                kind: ExprKind::Scope {
                    body: vec![Statement::Expr(left), Statement::Expr(right)],
                    value: Box::new(Expr::boolean(identical == (op == ast::CmpOp::Is))),
                    clear: Vec::new(),
                },
            });
        }
        // Python has exactly two bool singletons. Restrict this to exact bools:
        // False and the integer zero can compare equal without being identical.
        if left.ty.is_bool() && right.ty.is_bool() {
            return Ok(Self::identity_result(
                vec![left, right],
                op == ast::CmpOp::IsNot,
            ));
        }
        if matches!(
            (left.ty, right.ty),
            (Type::IntEnum(_), Type::Int) | (Type::Int, Type::IntEnum(_))
        ) {
            return Ok(Expr {
                ty: Type::Bool,
                kind: ExprKind::Scope {
                    body: vec![Statement::Expr(left), Statement::Expr(right)],
                    value: Box::new(Expr::boolean(op == ast::CmpOp::IsNot)),
                    clear: vec![],
                },
            });
        }
        let types = [left.ty, right.ty].map(|ty| self.types.payload(ty).unwrap_or(ty));
        if matches!((left.ty, right.ty), (Type::Callable(_), Type::Callable(_)))
            && [left.ty, right.ty].iter().all(|&ty| {
                let signature = self.types.wrapped_signature(ty).unwrap_or(ty);
                self.types
                    .signature(signature)
                    .is_some_and(|(params, result)| {
                        matches!(params.as_slice(), [arg] if self.types.is_len_argument(*arg))
                            && result == Type::Int
                    })
            })
        {
            return Ok(Self::identity_result(
                vec![left, right],
                op == ast::CmpOp::IsNot,
            ));
        }
        if types.iter().any(|&ty| self.types.is_value_struct(ty)) {
            return Err(error(
                self.source,
                node,
                "imre.struct values have no observable identity; compare them with ==",
            ));
        }
        if let Some(&ty) = types.iter().find(|t| matches!(t, Type::AnnotationValue(_)))
            && types.iter().all(|t| {
                matches!(
                    t,
                    Type::AnnotationValue(_)
                        | Type::ForwardRef(_)
                        | Type::BuiltinClass
                        | Type::None
                        | Type::Str
                )
            })
        {
            let expr = Expr {
                ty: Type::Bool,
                kind: ExprKind::Builtin(
                    Builtin::AnnotationIs,
                    vec![
                        self.box_annotation(left, ty),
                        self.box_annotation(right, ty),
                    ],
                ),
            };
            return Ok(if op == ast::CmpOp::IsNot {
                Expr::not(expr)
            } else {
                expr
            });
        }
        // Prefer the broader domain when comparing a mixed factory
        // result to a source stream, regardless of operand order.
        if let Some((union, members)) = types
            .iter()
            .rev()
            .filter_map(|&ty| self.types.members(ty).map(|members| (ty, members)))
            .max_by_key(|(ty, members)| (self.types.stream_records(*ty).is_some(), members.len()))
            && (self.types.is_io_union(union)
                || self.types.stream_records(union).is_some()
                || self.types.text_or_buffer(union)
                // The same tagged record pointer is stable through copies
                // and optional storage, even across distinct descriptors.
                || members.iter().all(|&ty| self.types.exact_record_arm(ty))
                // A tagged enum word can be compared with the same
                // marker in a group. Never compare tuple owners this way.
                || self.types.text_enum_values(union)
                    && types.iter().any(|ty| matches!(ty, Type::Enum(_)))
                || members.iter().all(|ty| {
                    matches!(
                        ty,
                        Type::Bool | Type::LogRecord | Type::Str | Type::Bytes | Type::Path
                    )
                }))
            && types.iter().all(|ty| {
                *ty == union
                    || members.contains(ty)
                    || (self.types.is_io_union(union) || self.types.stream_records(union).is_some())
                        && (self.types.is_line_stream(*ty) || self.types.stream_widens(*ty, union))
            })
        {
            // A member's pointer and its tagged union word can differ. Put both
            // operands in the same representation while preserving None and bool.
            let target = if [left.ty, right.ty] == types {
                union
            } else {
                self.types.optional(union)
            };
            return Ok(Self::identity_result(
                vec![
                    self.coerce(left, target, node)?,
                    self.coerce(right, target, node)?,
                ],
                op == ast::CmpOp::IsNot,
            ));
        }
        let wrapper_attributes = matches!((left.ty, right.ty), (Type::Tuple(_), Type::Tuple(_)))
            && [&left, &right].iter().any(|value| {
                matches!(
                    value.kind,
                    ExprKind::Builtin(Builtin::WrapperAttributes(_), _)
                ) || self.is_partial_args(value)
            });
        // Namespace owners and their backing dictionaries are distinct rooted
        // objects. Optional storage preserves their pointer words and None tag.
        let namespace = types
            .iter()
            .any(|ty| matches!(ty, Type::SimpleNamespace(_)))
            && types
                .iter()
                .all(|ty| matches!(ty, Type::SimpleNamespace(_) | Type::Dict(_) | Type::None));
        if wrapper_attributes || namespace || types.iter().all(|ty| matches!(ty, Type::CmpKey(..)))
        {
            return Ok(Self::identity_result(
                vec![left, right],
                op == ast::CmpOp::IsNot,
            ));
        }
        // Class handles in a tagged selector own a boxed name, which
        // need not use the same allocation as a second handle. Records
        // preserve their own identity. Do not admit general tuple identity.
        if [left.ty, right.ty] != [Type::BuiltinClass; 2]
            && types.iter().any(|&ty| self.types.class_selector(ty))
            && types
                .iter()
                .all(|&ty| self.types.class_selector(ty) || matches!(ty, Type::Class(_)))
            && !types.iter().all(|&ty| {
                self.types
                    .members(ty)
                    .is_some_and(|arms| arms.iter().any(|a| matches!(a, Type::VarTuple(_))))
            })
        {
            let same = Expr {
                ty: Type::Bool,
                kind: ExprKind::Builtin(Builtin::ClassSelectorIdentity, vec![left, right]),
            };
            return Ok(if op == ast::CmpOp::IsNot {
                Expr::not(same)
            } else {
                same
            });
        }
        if types == [Type::BuiltinClass; 2] {
            return Ok(Expr {
                ty: Type::Bool,
                kind: ExprKind::Compare(
                    vec![left, right],
                    vec![if op == ast::CmpOp::Is {
                        CmpOp::Eq
                    } else {
                        CmpOp::NotEq
                    }],
                ),
            });
        }
        if types.iter().any(|ty| {
            matches!(
                ty,
                Type::PlainObject | Type::StrDescriptor(_) | Type::Placeholder(_)
            )
        }) && (types == [left.ty, right.ty] || types[0] == types[1])
        {
            if types[0] == types[1] {
                return Ok(Self::identity_result(
                    vec![left, right],
                    op == ast::CmpOp::IsNot,
                ));
            }
            return Ok(Expr {
                ty: Type::Bool,
                kind: ExprKind::Scope {
                    body: vec![Statement::Expr(left), Statement::Expr(right)],
                    value: Box::new(Expr::boolean(op == ast::CmpOp::IsNot)),
                    clear: vec![],
                },
            });
        }
        if types.contains(&Type::StringIterable) && types == [left.ty, right.ty] {
            // Both operands must reach identity with the same pointer tag.
            let left = self.coerce(left, Type::StringIterable, node)?;
            let right = self.coerce(right, Type::StringIterable, node)?;
            return Ok(Self::identity_result(
                vec![left, right],
                op == ast::CmpOp::IsNot,
            ));
        }
        if let (Type::Class(a), Type::Class(b)) = (left.ty, right.ty)
            && self.native_mock(a)
            && self.native_mock(b)
        {
            return Ok(Self::identity_result(
                vec![self.mock_node(left, a), self.mock_node(right, b)],
                op == ast::CmpOp::IsNot,
            ));
        }
        if !(types
            .iter()
            .all(|ty| matches!(ty, Type::IntEnum(_) | Type::StrEnum(_) | Type::Enum(_)))
            || types.iter().all(|ty| {
                matches!(
                    ty,
                    Type::Exception
                        | Type::ImportException
                        | Type::TimeoutExpired
                        | Type::NamedException(_)
                        | Type::None
                )
            })
            || (types
                .iter()
                .all(|&ty| matches!(ty, Type::VarTuple(_)) || self.types.is_plain_tuple(ty))
                && types.iter().any(|&ty| self.types.stable_tuple_identity(ty)))
            || types == [Type::NativeModule; 2]
            || types == [Type::ModuleNamespace; 2]
            || types
                .iter()
                .all(|ty| matches!(ty, Type::ForwardRef(_) | Type::Callable(_)))
            || types
                .iter()
                .all(|ty| matches!(ty, Type::Str | Type::StrLiteral(_) | Type::Bytes))
            || types.iter().all(|ty| {
                matches!(
                    ty,
                    Type::ListInt
                        | Type::List(_)
                        | Type::Dict(_)
                        | Type::ChainMap(_)
                        | Type::Set(_)
                        | Type::FrozenStrings
                        | Type::FrozenInts
                        | Type::Deque(_)
                        | Type::Class(_)
                        | Type::ModuleSpec(_)
                )
            })
            || types == [Type::Str; 2]
            || types.iter().all(|ty| {
                matches!(
                    ty,
                    Type::Context | Type::ContextVar(_) | Type::ContextToken(_)
                )
            })
            || (types.contains(&Type::ContextMissing)
                && types
                    .iter()
                    .all(|ty| matches!(ty, Type::ContextMissing | Type::ObjectValue)))
            || types == [Type::LogRecord; 2]
            || types.iter().all(|ty| matches!(ty, Type::NullContext(_)))
            || (types.iter().any(|ty| matches!(ty, Type::Cursor(_)))
                && types
                    .iter()
                    .all(|ty| matches!(ty, Type::Cursor(_) | Type::Class(_))))
            || (types
                .iter()
                .any(|&ty| self.types.cursor_element(ty) == Some(Type::ObjectValue))
                && types
                    .iter()
                    .all(|ty| matches!(ty, Type::Cursor(_) | Type::StringIO | Type::BytesIO)))
            || types == [Type::Path; 2]
            || (types.iter().all(|ty| matches!(ty, Type::Tuple(_)))
                && types
                    .iter()
                    .any(|ty| self.types.tuple_metadata(*ty).is_some()))
            || types == [Type::SysImplementation; 2]
            || types == [Type::Logger; 2]
            || types
                .iter()
                .all(|ty| matches!(ty, Type::Popen(..) | Type::ActivePopen))
            || types == [Type::LogManager; 2]
            || types
                .iter()
                .all(|ty| matches!(ty, Type::RedirectStdout { .. }))
            || types == [Type::StringIO; 2]
            || types == [Type::HandlerLock; 2]
            || types == [Type::TimedFileHandler; 2]
            || types == [Type::ClockTime; 2]
            || types.iter().all(|&t| {
                matches!(t, Type::Calendar(_))
                    || self
                        .types
                        .payload(t)
                        .is_some_and(|p| matches!(p, Type::Calendar(_)))
            })
            || types == [Type::PathInfo; 2]
            || types == [Type::CodecInfo; 2]
            || types == [Type::JsonDecoder; 2]
            || types == [Type::JsonEncoder; 2]
            || types == [Type::Poll; 2]
            || types == [Type::Socket; 2]
            || types == [Type::ProcessSelectorClass; 2]
            || types == [Type::CodecWriterClass; 2]
            || types.iter().all(|ty| {
                matches!(
                    ty,
                    Type::TextOutput
                        | Type::CodecWriter
                        | Type::TextIO
                        | Type::TextWrapper
                        | Type::StringIO
                )
            })
            || types
                .iter()
                .all(|ty| matches!(ty, Type::BytesIO | Type::StringIO | Type::BinaryIO))
            || types.iter().copied().all(numeric::is_buffer)
            || types == [Type::ByteArray; 2]
            || types == [Type::Hash; 2])
        {
            if types.iter().all(|ty| matches!(ty, Type::Tuple(_))) {
                return Err(self.unsupported_builtin("tuple identity comparison", node));
            }
            if types.contains(&Type::Unrepresented) {
                return Err(self.unsupported_builtin("Python object identity comparison", node));
            }
            if types.contains(&Type::Float) {
                return Err(self.unsupported_builtin("float identity comparison", node));
            }
            return Err(error(
                self.source,
                node,
                "identity comparisons require supported stable object identities",
            ));
        }
        Ok(Self::identity_result(
            vec![left, right],
            op == ast::CmpOp::IsNot,
        ))
    }

    pub(super) fn identity_result(values: Vec<Expr>, negate: bool) -> Expr {
        let identity = Expr {
            ty: Type::Bool,
            kind: ExprKind::Builtin(Builtin::NominalIdentity, values),
        };
        if negate {
            Expr::not(identity)
        } else {
            identity
        }
    }

    /// Guards can fail. Only unconditional cases count toward a finite match.
    pub(super) fn enum_exhaustive(
        &self,
        ty: Type,
        cases: ast::NodeList<'_, ast::kind::MatchCase>,
    ) -> bool {
        let payload = self.types.payload(ty);
        let (Type::IntEnum(class) | Type::StrEnum(class) | Type::Enum(class)) =
            payload.unwrap_or(ty)
        else {
            return false;
        };
        let members = self.classes.declarations.definitions[class]
            .enum_members
            .as_ref()
            .unwrap();
        let mut remaining = vec![true; members.values.len()];
        let mut none = payload.is_some();
        let mut patterns: Vec<_> = cases
            .iter()
            .filter(|case| case.guard().is_none())
            .map(|case| case.pattern())
            .collect();
        while let Some(pattern) = patterns.pop() {
            match pattern.classify() {
                ast::PatternKind::MatchValue(value) => {
                    if let Some(attr) = value.value().as_attribute_expr()
                        && self.class_reference(attr.value()) == Some(class)
                        && let Some(&member) = members.names.get(attr.attr().as_str())
                    {
                        remaining[member] = false;
                    }
                }
                ast::PatternKind::MatchSingleton(value)
                    if value.value() == ast::Singleton::None =>
                {
                    none = false
                }
                ast::PatternKind::MatchAs(value) if let Some(inner) = value.pattern() => {
                    patterns.push(inner)
                }
                ast::PatternKind::MatchOr(or) => patterns.extend(or.patterns()),
                _ => {}
            }
        }
        !none && !remaining.contains(&true)
    }
}

#[cfg(test)]
mod tests {
    const PREFIX: &str = "from enum import StrEnum, auto\nclass State(StrEnum):\n    OPEN = auto()\n    ALIAS = OPEN\n    SAME = 'open'\n    CLOSED = 'off'\n";

    fn check(body: &str) -> std::result::Result<(), String> {
        crate::check(&format!("{PREFIX}{body}"))
    }

    #[test]
    fn exhaustive_unguarded_members_and_none_close_only_the_actual_domain() {
        check("def result(value: State | None) -> int:\n    match value:\n        case None:\n            return 0\n        case State.ALIAS | State.CLOSED:\n            return 1\n").unwrap();
        check("def narrowed(value: State | None) -> int:\n    if value is None:\n        return 0\n    match value:\n        case State.OPEN | State.CLOSED:\n            return 1\n").unwrap();
        for body in [
            "def missing(value: State) -> int:\n    match value:\n        case State.OPEN | State.ALIAS:\n            return 1\n",
            "def guarded(value: State, ready: bool) -> int:\n    match value:\n        case State.OPEN if ready:\n            return 1\n        case State.CLOSED:\n            return 2\n",
            "def nullable(value: State | None) -> int:\n    match value:\n        case State.OPEN | State.CLOSED:\n            return 2\n",
        ] {
            assert!(check(body).is_err(), "{body}");
        }
    }

    #[test]
    fn assert_never_requires_a_semantic_proof_even_when_ty_diagnostics_are_ignored() {
        let imported = "from typing import assert_never as exhausted\n";
        let skipped = "  # ty: ignore[type-assertion-failure]\n";
        for body in [
            "def f(v: State) -> None:\n    if v == State.OPEN or v == State.ALIAS:\n        return\n    exhausted(v)",
            "def f(v: State | None) -> None:\n    if v == State.OPEN or v == State.CLOSED:\n        return\n    exhausted(v)",
            "def f(v: State, set_open: bool) -> None:\n    if v == State.OPEN:\n        return\n    if set_open:\n        v = State.OPEN\n    if v == State.CLOSED:\n        return\n    exhausted(v)",
            "def f(v: State, next_state: State, steps: list[int]) -> None:\n    if v == State.OPEN:\n        return\n    for i in steps:\n        if v == State.CLOSED:\n            v = next_state\n            continue\n        exhausted(v)",
        ] {
            let err = crate::check(&format!("{imported}{PREFIX}{body}{skipped}")).unwrap_err();
            assert!(
                err.contains("assert_never requires an exhausted StrEnum domain"),
                "{err}"
            );
        }
        let body = "def f(v: State) -> None:\n    try:\n        if v == State.OPEN:\n            return\n    finally:\n        if v == State.CLOSED:\n            return\n";
        let two_members = "from enum import StrEnum\nclass State(StrEnum):\n    OPEN = 'open'\n    CLOSED = 'closed'\n";
        for cleanup in [
            "        exhausted(v)\n",
            "        try:\n            exhausted(v)\n        except LookupError:\n            pass\n",
        ] {
            let err = crate::check(&format!("{imported}{two_members}{body}{cleanup}")).unwrap_err();
            assert!(
                err.contains("assert_never inside finally is unsupported"),
                "{err}"
            );
        }
    }

    #[test]
    fn nominal_stores_preserve_identity_and_require_explicit_string_projection() {
        let echo = "def echo(value: str) -> str:\n    return repr(value)\n";
        let rejected = check(&format!("{echo}print(echo(State.OPEN))\n")).unwrap_err();
        assert!(
            rejected.contains("str(member) or member.value"),
            "{rejected}"
        );
        check(&format!(
            "{echo}print(echo(State.OPEN.value))\nprint(echo(str(State.CLOSED)))\n"
        ))
        .unwrap();
        for source in [
            "def wrong() -> State:\n    return 'open'\n",
            "class Other(StrEnum):\n    OPEN = 'open'\ndef wrong() -> State:\n    return Other.OPEN\n",
            "def mutate(value: State) -> None:\n    value.name = 'different'\n",
            "def wrong(value: State) -> bool:\n    return value is 'open'\n",
            "def bad(value: str) -> State:\n    return State(value)\n",
        ] {
            assert!(check(source).is_err(), "{source}");
        }
    }

    #[test]
    fn rejects_dynamic_class_definitions_and_shadowed_auto() {
        for declaration in [
            "class Invalid(StrEnum):\n    ITEM = 1\n",
            "class Invalid(StrEnum):\n    ITEM = 'a' + 'b'\n",
            "class Invalid(StrEnum):\n    ITEM = auto(1)\n",
            "class Invalid(StrEnum):\n    mro = 'reserved'\n",
            "class Invalid(StrEnum):\n    ITEM = auto()\n    ITEM = 'other'\n",
            "class Invalid(StrEnum):\n    auto = 'member'\n    ITEM = auto()\n",
            "class Invalid(StrEnum):\n    ITEM = 'x'\n    def __str__(self) -> str:\n        return 'y'\n",
            "class Invalid(StrEnum):\n    pass\n",
        ] {
            assert!(
                crate::check(&format!("from enum import StrEnum, auto\n{declaration}")).is_err(),
                "{declaration}"
            );
        }
    }
}
