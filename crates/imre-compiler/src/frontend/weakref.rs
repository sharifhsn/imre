//! Typed operations on source records observed through a Python weak proxy.

use super::*;

impl Checker<'_> {
    /// Preserve an explicitly constructed weak table under a mutable
    /// mapping annotation. Its allocation site owns the invariant schema.
    pub(super) fn annotated_weak_mapping(
        &self,
        assign: ast::StmtAnnAssign<'_>,
    ) -> Result<Option<Type>, String> {
        let Some(call) = assign.value().and_then(ast::Expr::as_call_expr) else {
            return Ok(None);
        };
        let ast::ExprKind::Subscript(sub) = assign.annotation().classify() else {
            return Ok(None);
        };
        if self.resolve(call.func()) != Some(Binding::Intrinsic(Intrinsic::WeakKeyDictionary))
            || self.graph.resolve_type(self.module, sub.value())
                != Some(Binding::Intrinsic(Intrinsic::NominalClass(
                    "collections.abc.MutableMapping",
                )))
        {
            return Ok(None);
        }
        let ast::ExprKind::Tuple(pair) = sub.slice().classify() else {
            return Ok(None);
        };
        let Some([key, value]) = pair.elts().as_array() else {
            return Ok(None);
        };
        let layout = |annotation: ast::Expr<'_>| {
            annotation_in_class(
                annotation,
                self.graph,
                self.module,
                self.classes.declarations,
                self.types,
                self.class,
            )
        };
        let key = layout(key)?;
        let value = layout(value)?;
        if !self.types.is_stream_handle(key)
            || !(self.types.is_stream_handle(value) || value == Type::Int)
        {
            return Ok(None);
        }
        let value = if value == Type::TextIO {
            self.types
                .stream_callback_payload(self.returns)
                .unwrap_or(value)
        } else {
            value
        };
        let ty = self
            .types
            .weak_dictionary((self.module, call.start().to_u32()));
        let Type::WeakKeyDict(id) = ty else {
            unreachable!()
        };
        if !self.types.bind_weak_key(id, key) || !self.types.bind_weak_value(id, value) {
            return Err(error(
                self.source,
                &assign,
                "weak mapping annotation conflicts with its stored key or value type",
            ));
        }
        Ok(Some(ty))
    }

    pub(super) fn weak_int_error(args: Vec<Expr>) -> Expr {
        calls::type_error(
            Type::None,
            args,
            "cannot create weak reference to 'int' object".into(),
        )
    }

    /// With non-nullable values, get(key) is None is an absence test, even
    /// before the first assignment has established a concrete value layout.
    pub(super) fn weak_presence_test(
        &mut self,
        value: ast::Expr<'_>,
        op: ast::CmpOp,
    ) -> Result<Option<Expr>, String> {
        if let ast::ExprKind::Call(call) = value.classify()
            && let ast::ExprKind::Attribute(attr) = call.func().classify()
            && attr.attr().as_str() == "get"
            && let ast::ExprKind::Name(name) = attr.value().classify()
            && let Some(slot) = self.stored_name(name.id())
            && matches!(self.locals[slot], Type::WeakKeyDict(_))
            && let Some([arg]) = call.arguments().args().as_array()
            && call.arguments().keywords().is_empty()
        {
            let map = self.expr(attr.value())?;
            let key = self.weak_dictionary_key(arg)?;
            if key.ty == Type::Int {
                return Ok(Some(Self::identity_is_none(
                    Self::weak_int_error(vec![map, key]),
                    op,
                )));
            }
            let found = self.weak_operation(map, key, None, Type::Bool, &call)?;
            return Ok(Some(if op == ast::CmpOp::Is {
                Expr::not(found)
            } else {
                found
            }));
        }
        Ok(None)
    }

    pub(super) fn custom_key(&self, ty: Type) -> bool {
        matches!(ty, Type::Class(id) if self.classes.methods[id].contains_key("__hash__")
            && self.classes.methods[id].contains_key("__eq__"))
    }

    pub(super) fn slot_hash(&mut self, key: Expr, at: &impl Ranged) -> Result<Expr, String> {
        let Type::Class(class) = key.ty else {
            unreachable!("a hash slot needs a record")
        };
        // The same base view can contain a hashable object or a child
        // whose equality override disabled the slot. Test the concrete
        // header after acquiring the operand exactly once.
        let hash = |checker: &mut Self, layout: usize, object: Expr| {
            let decl = &checker.classes.declarations.definitions[layout];
            if matches!(
                decl.static_bindings.get("__hash__"),
                Some(crate::classes::ClassValue::DisabledHash)
            ) {
                return Ok(calls::type_error(
                    Type::Int,
                    vec![object],
                    format!("unhashable type: '{}'", decl.name),
                ));
            }
            checker.require_protocol(layout, "__hash__", at)?;
            let value = checker.record_slot(layout, object, "__hash__", &[], at)?;
            checker.expect(Type::Int, value.ty, at)?;
            Ok(Expr {
                ty: Type::Int,
                kind: ExprKind::Builtin(Builtin::SlotHash, vec![value]),
            })
        };
        if self.classes.has_concrete_subclasses(class) {
            self.dispatch_record(class, key, at, hash)
        } else {
            hash(self, class, key)
        }
    }

    pub(super) fn slot_equal(
        &mut self,
        stored: Expr,
        query: Expr,
        at: &impl Ranged,
    ) -> Result<Expr, String> {
        if stored.ty != query.ty {
            return Err(error(
                self.source,
                at,
                "custom equality requires identical nominal types",
            ));
        }
        let equal = self.record_primitive(stored, "__eq__", &[query], at)?;
        self.expect(Type::Bool, equal.ty, at)?;
        Ok(equal)
    }

    /// Hold each source operand once, then invoke the real compiled slots.
    /// A fresh weak reference is compared even when both referents are identical.
    pub(super) fn weak_operation(
        &mut self,
        map: Expr,
        key: Expr,
        value: Option<Expr>,
        result: Type,
        at: &impl Ranged,
    ) -> Result<Expr, String> {
        let Type::WeakKeyDict(id) = map.ty else {
            unreachable!()
        };
        let key = match self.types.weak_key(id) {
            Some(expected)
                if self.types.is_stream_handle(expected) && self.types.is_stream_handle(key.ty) =>
            {
                self.coerce(key, expected, at)?
            }
            _ => key,
        };
        if !self.types.bind_weak_key(id, key.ty) {
            return Err(error(
                self.source,
                at,
                "weak table requires a single exact key class",
            ));
        }
        let op = |ty, builtin, args| Expr {
            ty,
            kind: ExprKind::Builtin(builtin, args),
        };
        if !self.custom_key(key.ty) {
            return Ok(match value {
                Some(v) => op(result, Builtin::WeakDictSet, vec![v, map, key]),
                None if result == Type::Bool => {
                    op(result, Builtin::WeakDictContains, vec![map, key])
                }
                None => op(result, Builtin::WeakDictGet, vec![map, key]),
            });
        }
        let mut scope = calls::ArgumentScope::default();
        let value = value.map(|v| scope.hold(self, v));
        let map = scope.hold(self, map);
        let key = scope.hold(self, key);
        let hash = self.slot_hash(key.clone(), at)?;
        let probe = scope.hold(
            self,
            op(Type::WeakProbe(id), Builtin::WeakProbeNew, vec![map, hash]),
        );
        let optional = self.types.optional(key.ty);
        let slot = self.hidden(optional);
        scope.clear.push(slot);
        let next = op(optional, Builtin::WeakProbeNext, vec![probe.clone()]);
        let absent = Self::identity_is_none(self.local(slot), ast::CmpOp::Is);
        let stored = Expr {
            ty: key.ty,
            kind: ExprKind::Unwrap(Box::new(self.local(slot))),
        };
        let compare = self.slot_equal(stored, key.clone(), at)?;
        let matched = op(
            Type::Bool,
            Builtin::WeakProbeMatch,
            vec![probe.clone(), compare],
        );
        scope.body.push(Statement::While(
            Expr::boolean(true),
            vec![
                Statement::Assign(slot, next),
                Statement::If(absent.clone(), vec![Statement::Break], vec![]),
                Statement::If(matched, vec![Statement::Break], vec![]),
                Statement::Clear(slot),
            ],
            vec![],
        ));
        Ok(scope.finish(match value {
            Some(v) => op(result, Builtin::WeakProbeSet, vec![v, probe, key]),
            None if result == Type::Bool => Expr::not(absent),
            None => op(result, Builtin::WeakProbeGet, vec![probe]),
        }))
    }

    /// Plain source classes may use identity or a checked pair of custom slots.
    pub(super) fn weak_dictionary_key(&mut self, node: ast::Expr<'_>) -> Result<Expr, String> {
        // Integers have a checked error path, never a record ABI call.
        let key = self.expr(node)?;
        if key.ty == Type::Int || self.types.is_stream_handle(key.ty) {
            return Ok(key);
        }
        if let Type::Class(id) = key.ty {
            let decl = &self.classes.declarations.definitions[id];
            if !self.graph.modules[decl.definition.module].bundled
                && decl.dataclass.is_none()
                && decl.enum_members.is_none()
                && decl.custom_eq.is_none()
                && decl.bases.is_empty()
                && !self.classes.has_concrete_subclasses(id)
                && !self.types.is_value_struct(key.ty)
                && !self.classes.declarations.has_empty_slots(id)
                && !decl.static_bindings.contains_key("__slots__")
                && (self.custom_key(key.ty)
                    || !["__eq__", "__hash__"].iter().any(|&name| {
                        decl.static_bindings.contains_key(name)
                            || self.classes.methods[id].contains_key(name)
                            || decl.concrete_methods.contains(name)
                    }))
            {
                return Ok(key);
            }
        }
        Err(error(
            self.source,
            &node,
            "weak dictionary key needs a weak-referenceable identity class",
        ))
    }

    pub(super) fn weak_proxy(&mut self, call: ast::ExprCall<'_>) -> Result<Expr, String> {
        self.reject_builtin_keywords(call)?;
        let target = match imre_ast::optional_tail(call.arguments().args()) {
            Some(([target], callback)) if callback.is_none_or(|arg| arg.is_none_literal_expr()) => {
                self.expr(target)?
            }
            _ => {
                return Err(error(
                    self.source,
                    &call,
                    "weakref.proxy requires one fixed record and an optional None callback",
                ));
            }
        };
        let Type::Class(class) = target.ty else {
            if matches!(
                target.ty,
                Type::None
                    | Type::Bool
                    | Type::Int
                    | Type::Float
                    | Type::Str
                    | Type::Bytes
                    | Type::ListInt
                    | Type::List(_)
                    | Type::Dict(_)
                    | Type::Tuple(_)
            ) {
                let name = match target.ty {
                    Type::None => "NoneType",
                    Type::ListInt | Type::List(_) => "list",
                    Type::Dict(_) => "dict",
                    Type::Tuple(_) => "tuple",
                    ty => self.exact_argument_type_name(ty).unwrap(),
                };
                return Ok(calls::type_error(
                    Type::None,
                    vec![target],
                    format!("cannot create weak reference to '{name}' object"),
                ));
            }
            return Err(error(
                self.source,
                &call,
                "weakref.proxy requires a fixed class instance",
            ));
        };
        let create = |checker: &mut Self, layout: usize, target: Expr| {
            let declaration = &checker.classes.declarations.definitions[layout];
            if checker.graph.modules[declaration.definition.module].bundled {
                return Err(error(
                    checker.source,
                    &call,
                    "weak proxy support requires a source-defined class",
                ));
            }
            // Explicit and generated slots have the same weakref rule.
            // Dispatch on the actual layout: an unslotted subclass of
            // this same target regains weak reference support.
            if declaration.slots_only {
                return Ok(calls::type_error(
                    Type::WeakProxy(class),
                    vec![target],
                    format!(
                        "cannot create weak reference to '{}' object",
                        declaration.name
                    ),
                ));
            }
            let callable = checker.classes.declares_call(layout);
            Ok(Expr {
                ty: Type::WeakProxy(class),
                kind: ExprKind::Builtin(
                    Builtin::WeakProxyNew,
                    vec![target, Expr::boolean(callable)],
                ),
            })
        };
        if self.classes.has_concrete_subclasses(class) {
            self.dispatch_record(class, target, &call, create)
        } else {
            create(self, class, target)
        }
    }

    pub(super) fn record_class_object(&self, class: usize) -> Expr {
        records::class_object(self.graph, &self.classes.declarations.definitions[class])
    }

    pub(super) fn weak_proxy_type_name(callable: bool) -> &'static str {
        if callable {
            "weakref.CallableProxyType"
        } else {
            "weakref.ProxyType"
        }
    }

    pub(super) fn weak_proxy_callable(proxy: Expr) -> Expr {
        Expr {
            ty: Type::Bool,
            kind: ExprKind::Builtin(Builtin::WeakProxyCallable, vec![proxy]),
        }
    }

    /// Class and hash protocols consult the proxy's own type even when its referent is gone.
    pub(super) fn weak_proxy_builtin(&self, name: &str, proxy: Expr) -> Option<Expr> {
        let result = |callable| {
            let class = Self::weak_proxy_type_name(callable);
            match name {
                "type" => annotations::class_value(class),
                "hash" => {
                    calls::type_error(Type::Int, vec![], format!("unhashable type: '{class}'"))
                }
                _ => unreachable!(),
            }
        };
        let callable = Self::weak_proxy_callable(proxy);
        if name == "callable" {
            return Some(callable);
        }
        if !matches!(name, "type" | "hash") {
            return None;
        }
        let yes = result(true);
        Some(Expr {
            ty: yes.ty,
            kind: ExprKind::Conditional(Box::new(callable), Box::new(yes), Box::new(result(false))),
        })
    }

    /// Upgrade only while performing an operation that accesses the referent.
    pub(super) fn weak_target(value: Expr) -> Expr {
        if let Type::WeakProxy(class) = value.ty {
            Expr {
                ty: Type::Class(class),
                kind: ExprKind::Builtin(Builtin::WeakProxyTarget, vec![value]),
            }
        } else {
            value
        }
    }

    /// A proxy object is evaluated before the arguments, but the referent is acquired only
    /// after every supplied argument has run. Argument code can drop the last strong owner.
    pub(super) fn weak_proxy_call(
        &mut self,
        call: ast::ExprCall<'_>,
        proxy: Expr,
        class: usize,
    ) -> Result<Expr, String> {
        let mut scope = calls::ArgumentScope::default();
        self.require_call_slots(class, &call)?;
        let proxy = scope.hold(self, proxy);
        let layouts: Vec<_> = self.classes.declarations.concrete_layouts(class).collect();
        let Some(signature) = layouts
            .iter()
            .find_map(|&id| self.classes.methods[id].get("__call__"))
            .cloned()
        else {
            if calls::starred(call) {
                return Err(error(
                    self.source,
                    &call,
                    "unpacking a call to a noncallable weak proxy is unsupported",
                ));
            }
            let mut args = call
                .arguments()
                .args()
                .iter()
                .chain(call.arguments().keywords().iter().map(|k| k.value()));
            let values = args
                .by_ref()
                .map(|arg| self.expr(arg))
                .collect::<std::result::Result<Vec<_>, _>>()?;
            return Ok(scope.finish(calls::type_error(
                Type::None,
                values,
                "'weakref.ProxyType' object is not callable".into(),
            )));
        };
        if layouts
            .iter()
            .filter_map(|&id| self.classes.methods[id].get("__call__"))
            .any(|other| other.id != signature.id)
            && (!call.arguments().keywords().is_empty()
                || call.arguments().args().len() + 1 != signature.params.len())
        {
            return Err(error(
                self.source,
                &call,
                "calling different weak proxy overrides requires all arguments positionally",
            ));
        }
        let (ty, bound) = self.bind_source(call, &signature, None, 1, Some(&mut scope))?;
        let ty = if let Some(&handle) = self.classes.contexts.get(&signature.id) {
            handle
        } else if self.classes.producer_items.contains_key(&signature.id) {
            Type::GeneratorContext
        } else if signature.asynchronous {
            self.types.coroutine(ty)
        } else {
            ty
        };
        let args: Vec<_> = bound
            .order
            .iter()
            .map(|&i| bound.values[i].clone())
            .collect();
        let invoke = |checker: &mut Self, layout: usize, target: Expr| {
            if checker.classes.methods[layout].contains_key("__call__") {
                checker.record_slot(layout, target, "__call__", &args, &call)
            } else {
                Ok(calls::type_error(
                    ty,
                    vec![],
                    "'weakref.ProxyType' object is not callable".into(),
                ))
            }
        };
        let target = Self::weak_target(proxy.clone());
        let mut result = if self.classes.has_concrete_subclasses(class) {
            self.dispatch_record(class, target, &call, invoke)?
        } else {
            invoke(self, class, target)?
        };
        if layouts
            .iter()
            .any(|&id| !self.classes.methods[id].contains_key("__call__"))
        {
            let error = calls::type_error(
                result.ty,
                vec![],
                "'weakref.ProxyType' object is not callable".into(),
            );
            result = Expr {
                ty: result.ty,
                kind: ExprKind::Conditional(
                    Box::new(Self::weak_proxy_callable(proxy)),
                    Box::new(result),
                    Box::new(error),
                ),
            };
        }
        Ok(scope.finish(result))
    }

    /// Operands may release each other's referents. Hold the original handles until both have evaluated.
    pub(super) fn weak_proxy_comparison(
        &mut self,
        values: Vec<Expr>,
        ops: &[ast::CmpOp],
        expression: ast::Expr<'_>,
    ) -> Result<Expr, String> {
        let [op @ (ast::CmpOp::Eq | ast::CmpOp::NotEq)] = ops else {
            return Err(error(
                self.source,
                &expression,
                "weak record proxies support single equality comparisons",
            ));
        };
        let mut scope = calls::ArgumentScope::default();
        let inputs: Vec<_> = values
            .into_iter()
            .map(|v| Self::weak_target(scope.hold(self, v)))
            .collect();
        if !inputs
            .iter()
            .all(|v| matches!(v.ty, Type::Class(id) if !self.decimal_class(id)))
        {
            return Err(error(
                self.source,
                &expression,
                "weak proxy equality requires comparable fixed records",
            ));
        }
        let op = if *op == ast::CmpOp::Eq {
            Compare::Equal
        } else {
            Compare::NotEqual
        };
        Ok(scope.finish(Expr {
            ty: Type::Bool,
            kind: ExprKind::Compare(inputs, vec![op.operator()]),
        }))
    }

    pub(super) fn weak_proxy_instance(&mut self, value: Expr, callable: bool) -> Expr {
        let mut scope = calls::ArgumentScope::default();
        let value = scope.hold(self, value);
        let yes = Expr::boolean(true);
        let no = Expr::boolean(false);
        if !matches!(value.ty, Type::WeakProxy(_)) {
            return scope.finish(no);
        }
        let actual = Self::weak_proxy_callable(value.clone());
        let other = self.evaluated_receiver(Some(Self::weak_target(value)), no);
        let (yes, no) = if callable { (yes, other) } else { (other, yes) };
        scope.finish(Expr {
            ty: Type::Bool,
            kind: ExprKind::Conditional(Box::new(actual), Box::new(yes), Box::new(no)),
        })
    }
}
