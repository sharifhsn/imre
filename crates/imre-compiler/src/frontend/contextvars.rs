//! A variable's exact value layout is independent of its identity and active context.
use super::*;
use crate::ir::ContextOperation as Op;

pub(super) fn op(operation: Op, ty: Type, args: Vec<Expr>) -> Expr {
    Expr {
        ty,
        kind: ExprKind::Builtin(Builtin::ContextVar(operation), args),
    }
}
impl Checker<'_> {
    /// A binding can strongly retain its payload for the life of a task. A
    /// token, context, or opaque callable can point back into that same state.
    /// Until the native heap can collect such cycles, admit checked data layouts.
    fn supported_context_payload(&self, ty: Type, has_default: bool) -> bool {
        let mut pending = vec![ty];
        let mut seen = std::collections::HashSet::new();
        while let Some(ty) = pending.pop() {
            if !seen.insert(ty) {
                continue;
            }
            match ty {
                Type::None
                | Type::Bool
                | Type::Int
                | Type::Float
                | Type::Str
                | Type::StrLiteral(_)
                | Type::Bytes
                | Type::ObjectValue
                | Type::ListInt
                | Type::Path
                | Type::PurePath(_)
                | Type::Calendar(_)
                | Type::PlainObject => {}
                Type::Class(id) => {
                    // The runtime formatter cannot invoke user repr on constructor defaults.
                    let classes = &self.classes.declarations.definitions;
                    let overrides_repr = || {
                        std::iter::once(id)
                        .chain(classes[id].bases.iter().copied())
                        .any(|owner| classes[owner].node().body().iter().any(|statement| {
                            matches!(statement.classify(), ast::StmtKind::FunctionDef(method) if method.name().as_str() == "__repr__")
                        }))
                    };
                    // A reachable-only build may have omitted the method from
                    // the lowered table. Its declaration still affects Python repr.
                    if has_default && overrides_repr() {
                        return false;
                    }
                    pending.extend_from_slice(&self.classes.fields[id]);
                    pending.extend_from_slice(&self.types.concrete_subclasses(id));
                }
                Type::List(_)
                | Type::Dict(_)
                | Type::Tuple(_)
                | Type::Set(_)
                | Type::Deque(_)
                | Type::Optional(_)
                | Type::Union(_) => {
                    pending.extend(self.types.children(ty));
                }
                _ => return false,
            }
        }
        true
    }

    pub(super) fn context_constructor(
        &mut self,
        call: ast::ExprCall<'_>,
        expected: Option<Type>,
    ) -> Result<Expr, String> {
        let Some([name]) = call.arguments().args().as_array() else {
            return Err(error(
                self.source,
                &call,
                "ContextVar requires one positional name and an optional keyword default",
            ));
        };
        let default = match call.arguments().keywords() {
            items0 if let Some([]) = items0.as_array() => None,
            items0
                if let Some([kw]) = items0.as_array()
                    && kw
                        .arg()
                        .as_ref()
                        .is_some_and(|name| name.as_str() == "default") =>
            {
                Some(&kw.value())
            }
            _ => {
                return Err(error(
                    self.source,
                    &call,
                    "ContextVar accepts only the default keyword",
                ));
            }
        };
        let name = self.expr_expected(name, Type::Str)?;
        let mut args = vec![name];
        let ty = if let Some(node) = default {
            let v = match expected {
                Some(ty) => self.expr_expected(*node, ty)?,
                None => Self::string_value(self.expr(*node)?),
            };
            let ty = expected.unwrap_or(if v.ty == Type::None {
                Type::ObjectValue
            } else {
                v.ty
            });
            args.push(self.coerce(v, ty, &node)?);
            ty
        } else {
            expected.unwrap_or(Type::ObjectValue)
        };
        if !self.supported_context_payload(ty, default.is_some()) {
            return Err(error(
                self.source,
                &call,
                "ContextVar bindings require an acyclic data layout and a default with native repr",
            ));
        }
        Ok(op(Op::Var, self.types.context_var(ty), args))
    }

    /// The layout of a present token payload, including one stored in a nullable slot.
    fn present_payload(&self, token: Type) -> Option<Type> {
        let value = self.types.context_value(token)?;
        Some(self.types.payload(value).unwrap_or(value))
    }

    pub(super) fn context_attribute(&self, receiver: &Expr, name: &str) -> Option<Expr> {
        let (kind, ty) = match (receiver.ty, name) {
            (Type::ContextVar(_), "name") => (Op::Name, Type::Str),
            (Type::ContextToken(id), "var") => (Op::TokenVar, Type::ContextVar(id)),
            (Type::ContextToken(_), "old_value")
                if self
                    .present_payload(receiver.ty)
                    .is_some_and(|ty| ty == Type::ObjectValue || self.boxable_value(ty)) =>
            {
                (Op::Old, Type::ObjectValue)
            }
            (Type::ContextToken(_), "MISSING") => (Op::Missing, Type::ContextMissing),
            _ => return None,
        };
        Some(op(kind, ty, vec![receiver.clone()]))
    }
    fn bind_context_operand(
        &mut self,
        value: Expr,
        body: &mut Vec<Statement>,
        slots: &mut Vec<usize>,
    ) -> Expr {
        let slot = self.hidden(value.ty);
        body.push(Statement::Assign(slot, value));
        slots.push(slot);
        self.local(slot)
    }

    /// A token for an arbitrary record can test for MISSING without erasing or
    /// formatting that record. Check the class binding, not the attribute's spelling.
    pub(super) fn context_missing_test(
        &mut self,
        left: ast::Expr<'_>,
        right: ast::Expr<'_>,
        negate: bool,
    ) -> Result<Option<Expr>, String> {
        for (old, sentinel, first) in [(left, right, true), (right, left, false)] {
            let (ast::ExprKind::Attribute(old), ast::ExprKind::Attribute(other)) =
                (old.classify(), sentinel.classify())
            else {
                continue;
            };
            if old.attr().as_str() != "old_value" || other.attr().as_str() != "MISSING" {
                continue;
            }
            let known = self.resolve(other.value())
                == Some(Binding::Intrinsic(Intrinsic::ContextToken))
                || (matches!(other.value().classify(),ast::ExprKind::Name(n) if self.names.get(n.id()).is_some_and(|slot| matches!(self.locals[*slot],Type::ContextToken(_)))));
            if !known {
                continue;
            }
            let receiver = self.expr(old.value())?;
            if !matches!(receiver.ty, Type::ContextToken(_)) {
                continue;
            }
            let sentinel = self.expr(sentinel)?;
            // A present object can be the singleton. Read it just as an assigned local would.
            if self.present_payload(receiver.ty) == Some(Type::ObjectValue) {
                let previous = op(Op::Old, Type::ObjectValue, vec![receiver]);
                let operands = if first {
                    vec![previous, sentinel]
                } else {
                    vec![sentinel, previous]
                };
                return Ok(Some(Self::identity_result(operands, negate)));
            }
            let a = op(Op::WasMissing, Type::Bool, vec![receiver]);
            let mut body = Vec::new();
            let mut clear = Vec::new();
            let value = if first {
                let v = self.bind_context_operand(a, &mut body, &mut clear);
                body.push(Statement::Expr(sentinel));
                v
            } else {
                body.push(Statement::Expr(sentinel));
                a
            };
            let value = if negate { Expr::not(value) } else { value };
            return Ok(Some(Expr {
                ty: Type::Bool,
                kind: ExprKind::Scope {
                    body,
                    value: Box::new(value),
                    clear,
                },
            }));
        }
        Ok(None)
    }

    /// Format invalid keys after evaluating every operand, including the fallback.
    pub(super) fn context_key_error(
        &mut self,
        ctx: Expr,
        key: Expr,
        fallback: Option<Expr>,
        key_first: bool,
        ty: Type,
        node: &impl Ranged,
    ) -> Result<Expr, String> {
        if !self.boxable_value(key.ty) {
            return Err(error(
                self.source,
                node,
                "Context keys require a ContextVar or a scalar with native repr",
            ));
        }
        let mut body = Vec::new();
        let mut clear = Vec::new();
        let key = if key_first {
            let key = self.bind_context_operand(key, &mut body, &mut clear);
            self.bind_context_operand(ctx, &mut body, &mut clear);
            key
        } else {
            self.bind_context_operand(ctx, &mut body, &mut clear);
            self.bind_context_operand(key, &mut body, &mut clear)
        };
        if let Some(fallback) = fallback {
            self.bind_context_operand(fallback, &mut body, &mut clear);
        }
        let repr = Expr {
            ty: Type::Str,
            kind: ExprKind::Builtin(Builtin::Repr, vec![key]),
        };
        let message = Expr {
            ty: Type::Str,
            kind: ExprKind::Binary(
                Binary::Add,
                Box::new(unpacking::string("a ContextVar key was expected, got ")),
                Box::new(repr),
                None,
            ),
        };
        let exc = Expr {
            ty: Type::Exception,
            kind: ExprKind::Exception {
                kind: exception_kind("TypeError").unwrap(),
                message: Some(Box::new(message)),
            },
        };
        let value = Expr {
            ty,
            kind: ExprKind::Builtin(Builtin::RaiseException, vec![exc]),
        };
        Ok(Expr {
            ty,
            kind: ExprKind::Scope {
                body,
                clear,
                value: Box::new(value),
            },
        })
    }

    /// Evaluate the eager fallback before looking up the binding: it can set the variable.
    fn context_get(
        &mut self,
        receiver: Option<Expr>,
        key: Expr,
        fallback: Option<Expr>,
        node: &impl Ranged,
    ) -> Result<Expr, String> {
        let Type::ContextVar(_) = key.ty else {
            if let Some(receiver) = receiver {
                return self.context_key_error(
                    receiver,
                    key,
                    fallback,
                    false,
                    Type::ObjectValue,
                    node,
                );
            }
            return Err(error(
                self.source,
                node,
                "Context mapping reads require a ContextVar key",
            ));
        };
        let ty = self.types.context_value(key.ty).unwrap();
        let mut body = Vec::new();
        let mut clear = Vec::new();
        let ctx = receiver.map(|v| self.bind_context_operand(v, &mut body, &mut clear));
        let key = self.bind_context_operand(key, &mut body, &mut clear);
        let args: Vec<_> = std::iter::once(key).chain(ctx.iter().cloned()).collect();
        let read = op(
            if ctx.is_some() {
                Op::ContextRead
            } else {
                Op::Read
            },
            ty,
            args.clone(),
        );
        let value = if let Some(f) = fallback {
            let f = self.bind_context_operand(f, &mut body, &mut clear);
            let joined = if ty == Type::ObjectValue
                && (self.boxable_value(f.ty) || f.ty == Type::ObjectValue)
            {
                Some(ty)
            } else {
                self.types.join(ty, f.ty).or_else(|| {
                    (self.boxable_value(ty) && self.boxable_value(f.ty))
                        .then_some(Type::ObjectValue)
                })
            };
            let joined = joined.ok_or_else(|| {
                error(
                    self.source,
                    node,
                    "context lookup value and fallback require a common representation",
                )
            })?;
            let yes = self.coerce(read, joined, node)?;
            let no = self.coerce(f, joined, node)?;
            let has = op(
                if ctx.is_some() {
                    Op::ContextContains
                } else {
                    Op::Contains
                },
                Type::Bool,
                args,
            );
            Expr {
                ty: joined,
                kind: ExprKind::Conditional(Box::new(has), Box::new(yes), Box::new(no)),
            }
        } else {
            read
        };
        Ok(Expr {
            ty: value.ty,
            kind: ExprKind::Scope {
                body,
                value: Box::new(value),
                clear,
            },
        })
    }
    pub(super) fn context_subscript(
        &mut self,
        ctx: Expr,
        key: ast::Expr<'_>,
    ) -> Result<Expr, String> {
        let var = self.expr(key)?;
        self.context_get(Some(ctx), var, None, &key)
    }
    pub(super) fn context_method(
        &mut self,
        receiver: Expr,
        name: &str,
        call: ast::ExprCall<'_>,
    ) -> Result<Expr, String> {
        let args = call.arguments().args();
        if name == "run" && receiver.ty == Type::Context {
            return self.context_run(receiver, call);
        }
        self.reject_builtin_keywords(call)?;
        match (receiver.ty, name, args) {
            (Type::ContextVar(_), "get", items0) if let Some([]) = items0.as_array() => {
                self.context_get(None, receiver, None, &call)
            }
            (Type::ContextVar(_), "get", items0) if let Some([default]) = items0.as_array() => {
                let fallback = Self::string_value(self.expr(default)?);
                self.context_get(None, receiver, Some(fallback), &call)
            }
            (Type::ContextVar(id), "set", items0) if let Some([value]) = items0.as_array() => {
                let ty = self.types.context_value(receiver.ty).unwrap();
                let value = self.expr_expected(value, ty)?;
                Ok(op(Op::Set, Type::ContextToken(id), vec![receiver, value]))
            }
            (Type::ContextVar(_), "reset", items0) if let Some([t]) = items0.as_array() => {
                let token = self.expr(t)?;
                if !matches!(token.ty, Type::ContextToken(_)) {
                    return Err(error(self.source, &t, "ContextVar.reset requires a Token"));
                }
                Ok(op(Op::Reset, Type::None, vec![receiver, token]))
            }
            (Type::Context, "copy", items0) if let Some([]) = items0.as_array() => {
                Ok(op(Op::Copy, Type::Context, vec![receiver]))
            }
            (Type::Context, "get", items0)
                if let Some(([key], rest)) = items0.split_first_chunk()
                    && rest.len() <= 1 =>
            {
                let key = self.expr(key)?;
                let invalid_key = !matches!(key.ty, Type::ContextVar(_));
                let fallback = if let Some([d]) = rest.as_array() {
                    Self::string_value(self.expr(d)?)
                } else {
                    Expr::none()
                };
                let checked = self.context_get(Some(receiver), key, Some(fallback), &call)?;
                if invalid_key {
                    self.graph.checked_overload(self.module, call.range());
                }
                Ok(checked)
            }
            _ => Err(error(
                self.source,
                &call,
                "unsupported contextvars method or signature",
            )),
        }
    }
    fn context_run(&mut self, ctx: Expr, call: ast::ExprCall<'_>) -> Result<Expr, String> {
        let mut scope = calls::ArgumentScope::default();
        let ctx = scope.hold(self, ctx);
        let (fn_node, args) = match imre_ast::context_run_arguments(call.arguments().args()) {
            Ok(args) => args,
            Err(message) => {
                let failure = self.sys_type_error(call, Type::None, message.to_owned())?;
                self.graph
                    .checked_missing_argument(self.module, call.range());
                return Ok(scope.finish(failure));
            }
        };
        if !call.arguments().keywords().is_empty() {
            return Err(error(
                self.source,
                &call,
                "Context.run currently requires the complete positional callback signature",
            ));
        }
        let bound = if let ast::ExprKind::Attribute(attr) = fn_node.classify()
            && matches!(attr.attr().as_str(), "get" | "set" | "reset")
            && let Ok(var) = self.expr(attr.value())
            && let Type::ContextVar(id) = var.ty
        {
            let ty = self.types.context_value(var.ty).unwrap();
            let var = scope.hold(self, var);
            Some(match (attr.attr().as_str(), args) {
                ("set", tail) if let Some([arg]) = tail.as_array() => {
                    let v = self.expr_expected(arg, ty)?;
                    let v = scope.hold(self, v);
                    op(Op::Set, Type::ContextToken(id), vec![var, v])
                }
                ("reset", tail) if let Some([arg]) = tail.as_array() => {
                    let t = self.expr(arg)?;
                    if !matches!(t.ty, Type::ContextToken(_)) {
                        return Err(error(
                            self.source,
                            &arg,
                            "ContextVar.reset requires a Token",
                        ));
                    }
                    let t = scope.hold(self, t);
                    op(Op::Reset, Type::None, vec![var, t])
                }
                ("get", tail) if tail.is_empty() => self.context_get(None, var, None, &call)?,
                ("get", tail) if let Some([arg]) = tail.as_array() => {
                    let fallback = Self::string_value(self.expr(arg)?);
                    let fallback = scope.hold(self, fallback);
                    self.context_get(None, var, Some(fallback), &call)?
                }
                _ => {
                    return Err(error(
                        self.source,
                        &call,
                        "unsupported ContextVar callback signature",
                    ));
                }
            })
        } else {
            None
        };
        let invoked = if let Some(invoked) = bound {
            invoked
        } else {
            let callback = self.expr(fn_node)?;
            let (params, returns) = self.types.signature(callback.ty).ok_or_else(|| {
                error(
                    self.source,
                    &fn_node,
                    "Context.run requires a callable with an exact signature",
                )
            })?;
            if args.len() != params.len() {
                return Err(error(
                    self.source,
                    &call,
                    "Context.run currently requires the complete positional callback signature",
                ));
            }
            // A reference to an exact, unbound synchronous definition has no
            // evaluation effects. Retaining its direct edge also avoids
            // spuriously treating every other same-signature callback as recursive.
            let direct = match &callback.kind {
                ExprKind::Callable {
                    function,
                    receiver: None,
                }
                | ExprKind::Builtin(Builtin::StaticFunction(function), _)
                    if !matches!(returns, Type::Coroutine(_)) =>
                {
                    Some(*function)
                }
                _ => None,
            };
            let callback = direct.is_none().then(|| scope.hold(self, callback));
            let mut values = Vec::new();
            for (arg, ty) in args.iter().zip(params) {
                let value = self.expr_expected(arg, ty)?;
                values.push(scope.hold(self, value));
            }
            if let Some(function) = direct {
                self.calls.insert(function);
                Expr {
                    ty: returns,
                    kind: ExprKind::Call(function, ir::CallArgs::positional(values)),
                }
            } else if matches!(returns, Type::Coroutine(_)) {
                self.indirect_coroutine(callback.unwrap(), values, returns)
            } else {
                Expr {
                    ty: returns,
                    kind: ExprKind::Invoke {
                        callable: Box::new(callback.unwrap()),
                        args: ir::CallArgs::positional(values),
                    },
                }
            }
        };
        let returns = invoked.ty;
        let previous = op(Op::Enter, Type::Context, vec![ctx.clone()]);
        let previous = scope.hold(self, previous);
        let result = self.hidden(returns);
        scope.clear.push(result);
        scope.body.push(Statement::Try {
            body: vec![Statement::Assign(result, invoked)],
            handlers: Vec::new(),
            orelse: Vec::new(),
            finalbody: vec![Statement::Expr(op(
                Op::Leave,
                Type::None,
                vec![ctx, previous],
            ))],
        });
        Ok(scope.finish(self.local(result)))
    }
}
