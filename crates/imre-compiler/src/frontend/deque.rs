//! Keep construction, argument evaluation and iterator acquisition in Python order.

use super::*;

/// Allocate a ring, or clear the receiver and replace its bound before taking new items.
fn initialize(ty: Type, receiver: Option<Expr>, bound: Expr) -> Expr {
    match receiver {
        Some(receiver) => Expr {
            ty: Type::None,
            kind: ExprKind::Builtin(Builtin::DequeReset, vec![receiver, bound]),
        },
        None => Expr {
            ty,
            kind: ExprKind::Builtin(Builtin::DequeNew, vec![bound]),
        },
    }
}

/// These deque slots have no native implementation.
fn unsupported_method(name: &str) -> bool {
    matches!(
        name,
        "insert"
            | "rotate"
            | "__repr__"
            | "__add__"
            | "__mul__"
            | "__rmul__"
            | "__imul__"
            | "__lt__"
            | "__le__"
            | "__eq__"
            | "__ne__"
            | "__gt__"
            | "__ge__"
    )
}

impl Checker<'_> {
    pub(super) fn unsupported_deque_descriptor(&self, attr: ast::ExprAttribute<'_>) -> bool {
        unsupported_method(attr.attr().as_str())
            && self.resolve(attr.value()) == Some(Binding::Intrinsic(Intrinsic::Deque))
    }

    /// Check each supplied expression before handing the invocation to the native descriptor.
    pub(super) fn unsupported_deque_call(
        &mut self,
        name: &str,
        call: ast::ExprCall<'_>,
    ) -> Result<Expr, String> {
        for arg in call.arguments().args() {
            let value = match arg.classify() {
                ast::ExprKind::Starred(starred) => starred.value(),
                other => other.view(),
            };
            self.evaluated_argument(value)?;
        }
        for keyword in call.arguments().keywords() {
            self.evaluated_argument(keyword.value())?;
        }
        Err(self.unsupported_builtin(&format!("collections.deque.{name}"), &call))
    }

    /// A saved method owns the receiver that was evaluated at attribute access.
    /// Its adapter has the same typed arguments as the corresponding direct call.
    pub(super) fn deque_attribute(
        &mut self,
        attribute: ast::ExprAttribute<'_>,
        receiver: Expr,
        element: Type,
    ) -> Result<Expr, String> {
        let name = attribute.attr().as_str();
        if unsupported_method(name) {
            return Err(self.unsupported_builtin(&format!("collections.deque.{name}"), &attribute));
        }
        let (builtin, parameters, returns) = match name {
            "maxlen" => {
                return Ok(Expr {
                    ty: self.types.optional(Type::Int),
                    kind: ExprKind::Builtin(Builtin::DequeMaxlen, vec![receiver]),
                });
            }
            "append" | "appendleft" => (
                Builtin::DequeAppend {
                    left: name == "appendleft",
                    extending: false,
                },
                vec![element],
                Type::None,
            ),
            "pop" | "popleft" => (
                Builtin::DequePop {
                    left: name == "popleft",
                },
                vec![],
                element,
            ),
            "clear" => (Builtin::DequeClear, vec![], Type::None),
            "reverse" => (Builtin::DequeReverse, vec![], Type::None),
            "__getitem__" => (Builtin::DequeGet { method: true }, vec![Type::Int], element),
            "__setitem__" => (Builtin::DequeSet, vec![Type::Int, element], Type::None),
            "__delitem__" => (
                Builtin::DequeDelete { method: true },
                vec![Type::Int],
                Type::None,
            ),
            "copy" | "__copy__" => (Builtin::DequeCopy, vec![], receiver.ty),
            _ => {
                return Err(error(
                    self.source,
                    &attribute,
                    "unsupported deque attribute",
                ));
            }
        };
        let mut bound = self.builtin_callable(Some(receiver), builtin, parameters, returns);
        if matches!(name, "__getitem__" | "__setitem__" | "__delitem__") {
            bound.ty = self.types.index_callable(bound.ty);
        }
        Ok(bound)
    }

    pub(super) fn deque_new(
        &mut self,
        call: ast::ExprCall<'_>,
        hint: Option<Type>,
    ) -> Result<Expr, String> {
        self.deque_initialize(call, hint, None)
    }

    fn deque_initialize(
        &mut self,
        call: ast::ExprCall<'_>,
        hint: Option<Type>,
        receiver: Option<Expr>,
    ) -> Result<Expr, String> {
        calls::reject_unpacking(call, self.source)?;
        let result = if receiver.is_some() {
            Type::None
        } else {
            self.types.deque(hint.unwrap_or(Type::Int))
        };
        let count = call.arguments().args().len() + call.arguments().keywords().len();
        if count > 2 {
            return self.deque_binding_error(
                call,
                receiver,
                result,
                format!("deque() takes at most 2 arguments ({count} given)"),
            );
        }
        let mut source = call.arguments().args().first();
        let mut limit = call.arguments().args().get(1);
        for keyword in call.arguments().keywords() {
            let destination = match keyword.arg().as_deref() {
                Some("iterable") => &mut source,
                Some("maxlen") => &mut limit,
                Some(name) => {
                    return self.deque_binding_error(
                        call,
                        receiver,
                        result,
                        format!("deque() got an unexpected keyword argument '{name}'"),
                    );
                }
                None => unreachable!("keyword unpacking was rejected"),
            };
            if destination.replace(keyword.value()).is_some() {
                let name = keyword.arg().map(|id| id.as_str()).unwrap();
                let position = if name == "iterable" { 1 } else { 2 };
                return self.deque_binding_error(
                    call,
                    receiver,
                    result,
                    format!(
                        "argument for deque() given by name ('{name}') and position ({position})"
                    ),
                );
            }
        }
        let optional = self.types.optional(Type::Int);
        let bound = if let Some(limit) = limit {
            let mut value = self.evaluated_argument(limit)?;
            if value.ty == Type::Bool {
                value = Expr {
                    ty: Type::Int,
                    kind: ExprKind::Builtin(Builtin::Int(None), vec![value]),
                };
            }
            if !matches!(value.ty, Type::None | Type::Int) && value.ty != optional {
                if !matches!(
                    value.ty,
                    Type::Float
                        | Type::Str
                        | Type::StrLiteral(_)
                        | Type::Bytes
                        | Type::Tuple(_)
                        | Type::ListInt
                        | Type::List(_)
                        | Type::Set(_)
                        | Type::Dict(_)
                        | Type::Deque(_)
                        | Type::PlainObject
                ) {
                    return Err(error(
                        self.source,
                        &limit,
                        "deque maxlen requires a known integer or None",
                    ));
                }
                return self.deque_binding_error(
                    call,
                    receiver,
                    result,
                    "an integer is required".to_owned(),
                );
            }
            self.coerce(value, optional, &limit)?
        } else {
            Expr::none()
        };
        let Some(source) = source else {
            return Ok(initialize(
                self.types.deque(hint.unwrap_or(Type::Int)),
                receiver,
                bound,
            ));
        };
        let mut input = self.expansion_input(
            source,
            hint.or_else(|| {
                matches!(source.classify(), ast::ExprKind::List(list) if list.elts().is_empty())
                    .then_some(Type::Int)
            }),
        )?;
        let limit_first = limit.is_some_and(|limit| limit.start() < source.start());
        if let Iteration::Container { iterable, .. } = &mut input {
            if matches!(
                iterable.ty,
                Type::None | Type::Bool | Type::Int | Type::Float | Type::PlainObject
            ) {
                let name = match iterable.ty {
                    Type::None => "NoneType".to_owned(),
                    Type::PlainObject => "object".to_owned(),
                    ty => self.type_name(ty),
                };
                let mut scope = calls::ArgumentScope::default();
                let receiver = receiver.map(|r| scope.hold(self, r));
                let bound = if limit_first {
                    let bound = scope.hold(self, bound);
                    scope.hold(self, iterable.clone());
                    bound
                } else {
                    scope.hold(self, iterable.clone());
                    scope.hold(self, bound)
                };
                let init = initialize(self.types.deque(hint.unwrap_or(Type::Int)), receiver, bound);
                return Ok(scope.finish(calls::type_error(
                    result,
                    vec![init],
                    format!("'{name}' object is not iterable"),
                )));
            }
            if matches!(iterable.ty, Type::StrLiteral(_)) {
                *iterable = Self::string_value(iterable.clone());
            }
        }
        let mut input = self.prepare_iteration(input, &source, false)?;
        self.hint_empty_iteration(&input, Some(hint.unwrap_or(Type::Int)));
        let element = hint.unwrap_or(self.locals[input.value]);
        let ty = self.types.deque(element);
        let target = self.hidden(ty);
        let limit_slot = self.hidden(bound.ty);
        let bound = Statement::Assign(limit_slot, bound);
        if limit_first {
            input.evaluate.insert(0, bound);
        } else {
            input.evaluate.push(bound);
        }
        let bound = self.local(limit_slot);
        let result = if let Some(receiver) = receiver {
            input
                .evaluate
                .insert(0, Statement::Assign(target, receiver));
            input.evaluate.push(Statement::Expr(initialize(
                ty,
                Some(self.local(target)),
                bound,
            )));
            Expr::none()
        } else {
            input
                .evaluate
                .push(Statement::Assign(target, initialize(ty, None, bound)));
            self.local(target)
        };
        let body = self.deque_fill(target, element, Iteration::Prepared(input), false, &call)?;
        Ok(Expr {
            ty: result.ty,
            kind: ExprKind::Scope {
                body,
                value: Box::new(result),
                clear: vec![target, limit_slot],
            },
        })
    }

    /// A rejection still evaluates the receiver and every argument before raising.
    fn deque_binding_error(
        &mut self,
        call: ast::ExprCall<'_>,
        receiver: Option<Expr>,
        result: Type,
        message: String,
    ) -> Result<Expr, String> {
        self.graph.checked_overload(self.module, call.range());
        self.graph.checked_keywords(
            self.module,
            call.arguments().keywords().iter().map(|node| node.range()),
        );
        for arg in call.arguments().args().iter().skip(2) {
            self.graph.checked_excess_argument(self.module, arg.range());
        }
        let mut values: Vec<_> = receiver.into_iter().collect();
        for arg in call
            .arguments()
            .args()
            .iter()
            .chain(call.arguments().keywords().iter().map(|k| k.value()))
        {
            values.push(self.evaluated_argument(arg)?);
        }
        Ok(calls::type_error(result, values, message))
    }

    fn deque_fill(
        &mut self,
        target: usize,
        element: Type,
        input: Iteration,
        left: bool,
        node: &impl Ranged,
    ) -> Result<Vec<Statement>, String> {
        self.expand_items(input, node, |checker, item| {
            let item = checker.coerce(item, element, node)?;
            Ok(vec![Statement::Expr(Expr {
                ty: Type::None,
                kind: ExprKind::Builtin(
                    Builtin::DequeAppend {
                        left,
                        extending: true,
                    },
                    vec![checker.local(target), item],
                ),
            })])
        })
    }

    /// Extend once from the original receiver, snapshotting an aliased deque source.
    pub(super) fn deque_extend(
        &mut self,
        receiver: Expr,
        element: Type,
        source: ast::Expr<'_>,
        name: &str,
    ) -> Result<Expr, String> {
        let target = self.hidden(receiver.ty);
        let mut input = self.expansion_input(source, Some(element))?;
        if let Iteration::Container {
            iterable,
            items: false,
        } = &mut input
        {
            if iterable.ty == receiver.ty {
                *iterable = Expr {
                    ty: receiver.ty,
                    kind: ExprKind::Builtin(
                        Builtin::DequeExtendSource,
                        vec![self.local(target), iterable.clone()],
                    ),
                };
            } else if matches!(iterable.ty, Type::StrLiteral(_)) {
                *iterable = Self::string_value(iterable.clone());
            }
        }
        let mut body = vec![Statement::Assign(target, receiver)];
        body.extend(self.deque_fill(target, element, input, name == "extendleft", &source)?);
        let value = if name == "__iadd__" {
            self.local(target)
        } else {
            Expr::none()
        };
        Ok(Expr {
            ty: value.ty,
            kind: ExprKind::Scope {
                body,
                value: Box::new(value),
                clear: vec![target],
            },
        })
    }

    pub(super) fn deque_method(
        &mut self,
        call: ast::ExprCall<'_>,
        attribute: ast::ExprAttribute<'_>,
        receiver: Expr,
        element: Type,
    ) -> Result<Expr, String> {
        let name = attribute.attr().as_str();
        if name == "rotate" {
            let count = match call.arguments().args() {
                items0
                    if let Some([]) = items0.as_array()
                        && call.arguments().keywords().is_empty() =>
                {
                    Expr::integer(1)
                }
                items0
                    if let Some([arg]) = items0.as_array()
                        && call.arguments().keywords().is_empty()
                        && !matches!(arg.classify(), ast::ExprKind::Starred(_)) =>
                {
                    let value = self.expr(arg)?;
                    if !matches!(value.ty, Type::Int | Type::Bool | Type::IntEnum(_)) {
                        return Err(self.unsupported_builtin("collections.deque.rotate", &call));
                    }
                    self.index_value(value, &arg)?
                }
                _ => return self.unsupported_deque_call(name, call),
            };
            return Ok(Expr {
                ty: Type::None,
                kind: ExprKind::Builtin(Builtin::DequeRotate, vec![receiver, count]),
            });
        }
        if unsupported_method(name) {
            return self.unsupported_deque_call(name, call);
        }
        if name == "__init__" {
            return self.deque_initialize(call, Some(element), Some(receiver));
        }
        if name == "reverse" {
            return self.sequence_reverse(stdlib::ReverseSequence::Deque, Some(receiver), call);
        }
        self.reject_builtin_keywords(call)?;
        let mut args = vec![receiver];
        let (builtin, ty) = match (name, call.arguments().args()) {
            ("append" | "appendleft", items0) if let Some([value]) = items0.as_array() => {
                args.push(self.expr_expected(value, element)?);
                (
                    Builtin::DequeAppend {
                        left: name == "appendleft",
                        extending: false,
                    },
                    Type::None,
                )
            }
            ("pop" | "popleft", items0) if let Some([]) = items0.as_array() => (
                Builtin::DequePop {
                    left: name == "popleft",
                },
                element,
            ),
            ("index", items0)
                if let Some(([value], bounds)) = items0.split_first_chunk()
                    && bounds.len() <= 2
                    && matches!(element, Type::Int | Type::Str | Type::Bool) =>
            {
                args.push(self.expr_expected(value, element)?);
                for bound in bounds {
                    args.push(self.integer_index(bound)?);
                }
                (Builtin::DequeIndex, Type::Int)
            }
            ("clear", items0) if let Some([]) = items0.as_array() => {
                (Builtin::DequeClear, Type::None)
            }
            ("__getitem__" | "__delitem__", items0) if let Some([index]) = items0.as_array() => {
                args.push(self.integer_index(index)?);
                if name == "__getitem__" {
                    (Builtin::DequeGet { method: true }, element)
                } else {
                    (Builtin::DequeDelete { method: true }, Type::None)
                }
            }
            ("__setitem__", items0) if let Some([index, value]) = items0.as_array() => {
                args.push(self.integer_index(index)?);
                args.push(self.expr_expected(value, element)?);
                (Builtin::DequeSet, Type::None)
            }
            ("copy" | "__copy__", items0) if let Some([]) = items0.as_array() => {
                (Builtin::DequeCopy, args[0].ty)
            }
            ("extend" | "extendleft" | "__iadd__", items0)
                if let Some([source]) = items0.as_array() =>
            {
                return self.deque_extend(args.pop().unwrap(), element, source, name);
            }
            _ => {
                return Err(error(
                    self.source,
                    &call,
                    "unsupported deque method or arguments",
                ));
            }
        };
        Ok(Expr {
            ty,
            kind: ExprKind::Builtin(builtin, args),
        })
    }
}
