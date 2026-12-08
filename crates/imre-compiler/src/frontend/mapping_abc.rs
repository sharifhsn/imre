//! Lower Mapping mixins through the concrete subclass's abstract primitives.

use super::*;

/// Preserve evaluated arguments when a class or ABC check raises at runtime.
fn type_error(result: Type, message: String, mut inputs: Vec<Expr>) -> Expr {
    inputs.push(Expr {
        ty: Type::Exception,
        kind: ExprKind::Exception {
            kind: exception_kind("TypeError").unwrap(),
            message: Some(Box::new(unpacking::string(message))),
        },
    });
    Expr {
        ty: result,
        kind: ExprKind::Builtin(Builtin::RaiseException, inputs),
    }
}

pub(super) fn abstract_message(class: &str, methods: &HashSet<String>) -> String {
    let mut names: Vec<_> = methods.iter().map(|name| format!("'{name}'")).collect();
    names.sort();
    let plural = if names.len() == 1 {
        "method"
    } else {
        "methods"
    };
    format!(
        "Can't instantiate abstract class {class} without an implementation for abstract {plural} {}",
        names.join(", ")
    )
}

impl Checker<'_> {
    /// These imported ABCs have a runtime class value that a function local can shadow.
    pub(super) fn mapping_class_import(&self, name: &str) -> bool {
        matches!(
            self.graph.modules[self.module].bindings.get(name),
            Some(Binding::Intrinsic(
                Intrinsic::Mapping | Intrinsic::NominalClass("collections.abc.MutableMapping")
            ))
        )
    }

    /// Calling an abstract class evaluates its arguments before reporting the missing methods.
    pub(super) fn abstract_class_call(
        &mut self,
        class: usize,
        call: &ast::ExprCall,
        message: String,
    ) -> Result<Expr, String> {
        calls::reject_unpacking(call, self.source)?;
        let mut inputs = Vec::new();
        for value in &call.arguments.args {
            inputs.push(self.expr(value)?);
        }
        for keyword in &call.arguments.keywords {
            inputs.push(self.expr(&keyword.value)?);
        }
        self.graph
            .checked_abstract_class_call(self.module, call.range());
        Ok(type_error(Type::Class(class), message, inputs))
    }

    /// Resolve declared Mapping subclasses statically and check class values at runtime.
    pub(super) fn mapping_issubclass(
        &mut self,
        call: &ast::ExprCall,
    ) -> Result<Option<Expr>, String> {
        let [child, parent] = call.arguments.args.as_ref() else {
            return Ok(None);
        };
        let Some(Binding::Intrinsic(parent @ (Intrinsic::Mapping | Intrinsic::TYPING_MAPPING))) =
            self.collection_binding(parent)
        else {
            return Ok(None);
        };
        self.reject_builtin_keywords(call)?;
        if parent == Intrinsic::Mapping
            && matches!(
                self.collection_binding(child),
                Some(Binding::Intrinsic(Intrinsic::TYPING_MAPPING))
            )
        {
            // typing.Mapping is a typing alias, not a class accepted by ABCMeta.
            return Ok(Some(type_error(
                Type::Bool,
                "issubclass() arg 1 must be a class".into(),
                vec![],
            )));
        }
        let matched = if let Some(id) = self.class_reference(child) {
            self.classes.declarations.definitions[id].mapping
        } else if matches!(
            self.collection_binding(child),
            Some(Binding::Intrinsic(
                Intrinsic::Mapping
                    | Intrinsic::TYPING_MAPPING
                    | Intrinsic::Counter
                    | Intrinsic::DefaultDict
            ))
        ) {
            true
        } else if let ast::Expr::Name(n) = child
            && !self.names.contains_key(n.id.as_str())
            && self.resolve(child).is_none()
            && matches!(
                n.id.as_str(),
                "dict"
                    | "str"
                    | "list"
                    | "tuple"
                    | "bool"
                    | "int"
                    | "bytes"
                    | "float"
                    | "object"
                    | "set"
            )
        {
            n.id == "dict"
        } else {
            let subject = self.expr(child)?;
            let mapping = annotations::class_value("collections.abc.Mapping");
            return self
                .builtin_subclass_values(subject, mapping, call)
                .map(Some);
        };
        Ok(Some(Expr::boolean(matched)))
    }

    pub(super) fn mapping_class(&self, ty: Type) -> Option<usize> {
        let Type::Class(id) = ty else { return None };
        self.classes.declarations.definitions[id]
            .mapping
            .then_some(id)
    }

    fn checked_mapping_size(
        &self,
        size: Expr,
        at: &impl Ranged,
        origin: ir::FixedOrigin,
    ) -> Result<Expr, String> {
        let size = if size.ty == Type::Bool {
            Expr {
                ty: Type::Int,
                kind: ExprKind::Builtin(Builtin::Int(None), vec![size]),
            }
        } else {
            self.expect(Type::Int, size.ty, at)?;
            size
        };
        Ok(Expr {
            ty: Type::Int,
            kind: ExprKind::Builtin(Builtin::LengthResult(Box::new(origin)), vec![size]),
        })
    }

    pub(super) fn mapping_length(
        &mut self,
        receiver: Expr,
        call: &ast::ExprCall,
    ) -> Result<Expr, String> {
        let size = self.record_primitive(receiver, "__len__", &[], call)?;
        let origin = self.call_origin(call);
        self.checked_mapping_size(size, call, origin)
    }

    /// Truth uses the concrete class's __bool__ when present, otherwise __len__.
    pub(super) fn record_truth(
        &mut self,
        class: usize,
        value: Expr,
        at: &impl Ranged,
        site: Option<ast::ExprRef<'_>>,
    ) -> Result<Expr, String> {
        let direct = |checker: &mut Self, class: usize, receiver: Expr| {
            if checker.classes.methods[class].contains_key("__bool__") {
                let site = checker.truth_call_site(site);
                checker.record_slot_at(class, receiver, "__bool__", &[], at, site)
            } else if checker.classes.declarations.definitions[class].mapping
                || checker.classes.methods[class].contains_key("__len__")
            {
                let size = checker.record_slot(class, receiver, "__len__", &[], at)?;
                let origin = checker.fixed_origin(at.range(), None);
                Ok(Expr {
                    ty: Type::Bool,
                    kind: ExprKind::Builtin(
                        Builtin::Bool,
                        vec![checker.checked_mapping_size(size, at, origin)?],
                    ),
                })
            } else {
                // The dispatch has already evaluated this ordinary instance.
                Ok(Expr::boolean(true))
            }
        };
        if self.classes.has_concrete_subclasses(class) {
            self.dispatch_record(class, value, at, direct)
        } else {
            direct(self, class, value)
        }
    }

    /// The caller has captured the arguments in source order and selected the
    /// concrete class. Only exceptions from __getitem__ reach the handler.
    fn mapping_lookup(
        &mut self,
        receiver: Expr,
        key: Expr,
        default: Option<Expr>,
        at: &impl Ranged,
    ) -> Result<Expr, String> {
        let class = self.mapping_class(receiver.ty).unwrap();
        let lookup = self.record_slot(class, receiver, "__getitem__", &[key], at)?;
        let (result, found, missing) = if let Some(default) = default {
            let common = self.types.join(lookup.ty, default.ty).ok_or_else(|| {
                error(
                    self.source,
                    at,
                    "Mapping.get requires a representable result and default",
                )
            })?;
            let result = self.hidden(common);
            (
                result,
                vec![Statement::Assign(result, self.coerce(lookup, common, at)?)],
                self.coerce(default, common, at)?,
            )
        } else {
            let result = self.hidden(Type::Bool);
            (
                result,
                vec![
                    Statement::Expr(lookup),
                    Statement::Assign(result, Expr::boolean(true)),
                ],
                Expr::boolean(false),
            )
        };
        let attempt = Statement::Try {
            body: found,
            handlers: vec![ir::ExceptHandler {
                matcher: crate::ir::ExceptionMatcher::Categories(vec![
                    exception_kind("KeyError").unwrap(),
                ]),
                name: None,
                body: vec![Statement::Assign(result, missing)],
            }],
            orelse: vec![],
            finalbody: vec![],
        };
        let value = self.local(result);
        Ok(Expr {
            ty: value.ty,
            kind: ExprKind::Scope {
                body: vec![attempt],
                value: Box::new(value),
                clear: vec![result],
            },
        })
    }

    /// Membership evaluates the needle before its receiver, then dispatches a
    /// concrete override or the inherited Mapping lookup.
    pub(super) fn mapping_membership(
        &mut self,
        key: Expr,
        owner: Expr,
        at: &impl Ranged,
    ) -> Result<Expr, String> {
        let at_key = self.hidden(key.ty);
        let at_owner = self.hidden(owner.ty);
        let class = self.mapping_class(owner.ty).unwrap();
        let direct = |checker: &mut Self, class: usize, receiver: Expr| {
            if checker.classes.methods[class].contains_key("__contains__") {
                let found = checker.record_slot(
                    class,
                    receiver,
                    "__contains__",
                    &[checker.local(at_key)],
                    at,
                )?;
                checker.test_truth(found, at)
            } else {
                checker.mapping_lookup(receiver, checker.local(at_key), None, at)
            }
        };
        let value = if self.classes.has_concrete_subclasses(class) {
            self.dispatch_record(class, self.local(at_owner), at, direct)?
        } else {
            direct(self, class, self.local(at_owner))?
        };
        Ok(Expr {
            ty: Type::Bool,
            kind: ExprKind::Scope {
                body: vec![
                    Statement::Assign(at_key, key),
                    Statement::Assign(at_owner, owner),
                ],
                value: Box::new(value),
                clear: vec![at_owner, at_key],
            },
        })
    }

    /// A call evaluates the Mapping receiver, key and supplied default before a lookup.
    pub(super) fn mapping_get(
        &mut self,
        call: &ast::ExprCall,
        receiver: Expr,
    ) -> Result<Expr, String> {
        calls::reject_unpacking(call, self.source)?;
        let owner = self.hidden(receiver.ty);
        let mut body = vec![Statement::Assign(owner, receiver)];
        let mut clear = vec![owner];
        let mut slots = [None; 2];
        let keywords = call.arguments.keywords.iter().map(|keyword| {
            (
                match keyword.arg.as_ref().map(|name| name.as_str()) {
                    Some("key") => 0,
                    Some("default") => 1,
                    _ => 2,
                },
                &keyword.value,
            )
        });
        for (position, expression) in call.arguments.args.iter().enumerate().chain(keywords) {
            if position >= slots.len() || slots[position].is_some() {
                return Err(error(
                    self.source,
                    call,
                    "Mapping.get requires a key and an optional default",
                ));
            }
            let value = self.expr(expression)?;
            let slot = self.hidden(value.ty);
            body.push(Statement::Assign(slot, value));
            clear.push(slot);
            slots[position] = Some(slot);
        }
        let key = slots[0].ok_or_else(|| error(self.source, call, "Mapping.get requires a key"))?;
        let default = slots[1]
            .map(|slot| self.local(slot))
            .unwrap_or(Expr::none());
        let value = self.mapping_lookup(self.local(owner), self.local(key), Some(default), call)?;
        if !call.arguments.keywords.is_empty() {
            self.graph.checked_overload(self.module, call.range());
        }
        Ok(Expr {
            ty: value.ty,
            kind: ExprKind::Scope {
                body,
                clear,
                value: Box::new(value),
            },
        })
    }
}
