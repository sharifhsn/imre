//! Function tools, including left folds and the public decorator defaults.

use super::*;

/// Python's runtime type name for exact values that cannot implement a call.
pub(super) fn noncallable_type(ty: Type) -> Option<&'static str> {
    Some(match ty {
        Type::None => "NoneType",
        Type::Bool => "bool",
        Type::Int => "int",
        Type::Float => "float",
        Type::Str | Type::StrLiteral(_) => "str",
        Type::Bytes => "bytes",
        Type::ListInt | Type::List(_) => "list",
        Type::Tuple(_) => "tuple",
        Type::Dict(_) => "dict",
        Type::Set(_) => "set",
        _ => return None,
    })
}

pub(super) fn wrapper_attributes(fields: ir::WrapperAttributes, types: &Types) -> Expr {
    Expr {
        ty: types.tuple(vec![Type::Str; fields.names().len()]),
        kind: ExprKind::Builtin(Builtin::WrapperAttributes(fields), vec![]),
    }
}

fn type_error(message: &str) -> Statement {
    Statement::raise(Expr {
        ty: Type::Exception,
        kind: ExprKind::Exception {
            kind: exception_kind("TypeError").unwrap(),
            message: Some(Box::new(unpacking::string(message))),
        },
    })
}

/// Expand exactly the same bounded attribute path during reachability and lowering.
pub(crate) fn attrgetter_lookup(
    factory: ast::ExprCall<'_>,
    call: ast::ExprCall<'_>,
) -> Option<ast::Tree<ast::kind::Expr>> {
    let (Some([ast::ExprKind::StringLiteral(path)]), Some([operand])) = (
        factory
            .arguments()
            .args()
            .as_array()
            .map(|nodes| nodes.map(|node| node.classify())),
        call.arguments().args().as_array(),
    ) else {
        return None;
    };
    let parts = path.value().to_str().split('.');
    // A long runtime string must not manufacture unbounded recursive compiler nodes.
    if !factory.arguments().keywords().is_empty()
        || !call.arguments().keywords().is_empty()
        || operand.is_starred_expr()
        || parts.clone().nth(8).is_some()
    {
        return None;
    }
    let range = call.range();
    let mut builder = ast::Builder::for_rewrite();
    let mut lookup = builder.copy_node(operand);
    for part in parts {
        lookup = syntax::member(&mut builder, range, lookup, part).into();
    }
    Some(builder.finish_tree(lookup))
}

impl Checker<'_> {
    pub(super) fn runtime_attrgetter(&self, node: &impl Ranged) -> Failure {
        self.classified_error(
            Kind::UnsupportedRepresentation,
            node,
            "operator.attrgetter requires native runtime attribute lookup",
        )
    }

    /// A literal, single-path getter can use the receiver's ordinary native attribute loads.
    pub(super) fn literal_attrgetter_call(
        &mut self,
        call: ast::ExprCall<'_>,
    ) -> Result<Option<Expr>, String> {
        let ast::ExprKind::Call(factory) = call.func().classify() else {
            return Ok(None);
        };
        if self.resolve(factory.func()) != Some(Binding::Intrinsic(Intrinsic::AttrGetter)) {
            return Ok(None);
        }
        let lookup =
            attrgetter_lookup(factory, call).ok_or_else(|| self.runtime_attrgetter(&call))?;
        self.expr(lookup.root()).map(Some)
    }

    /// Check each argument in source order and hold it across the later calls.
    fn wrapper_arguments<const N: usize>(
        &mut self,
        call: ast::ExprCall<'_>,
        names: [&str; N],
    ) -> Result<(calls::ArgumentScope, [Expr; N], [bool; 2]), String> {
        let mut supplied = call
            .arguments()
            .args()
            .iter()
            .enumerate()
            .collect::<Vec<_>>();
        for keyword in call.arguments().keywords() {
            let index = names
                .iter()
                .position(|name| keyword.arg().as_deref() == Some(*name))
                .ok_or_else(|| error(self.source, &keyword, "unsupported wrapper keyword"))?;
            supplied.push((index, keyword.value()));
        }
        let mut fields: [Option<Expr>; N] = std::array::from_fn(|_| None);
        let mut scope = calls::ArgumentScope::default();
        for (index, node) in supplied {
            let slot = fields
                .get_mut(index)
                .filter(|slot| slot.is_none())
                .ok_or_else(|| error(self.source, &node, "invalid wrapper argument binding"))?;
            let value = self.expr(node)?;
            *slot = Some(scope.hold(self, value));
        }
        if fields[..N - 2].iter().any(Option::is_none) {
            return Err(error(
                self.source,
                &call,
                "native wrapper updates require a wrapped function",
            ));
        }
        // Explicit empty tuples suppress copying. Each omitted option
        // independently uses its CPython default. The evaluated operands
        // remain in the argument scope even when no metadata is observed.
        let empty = self.types.tuple(Vec::new());
        if fields[N - 2..]
            .iter()
            .any(|field| field.as_ref().is_some_and(|value| value.ty != empty))
        {
            return Err(self.unsupported_builtin("copying wrapper metadata", &call));
        }
        let copy = [fields[N - 2].is_none(), fields[N - 1].is_none()];
        Ok((
            scope,
            fields.map(|value| value.unwrap_or_else(Expr::none)),
            copy,
        ))
    }

    pub(super) fn attach_wrapped(
        &self,
        wrapper: Expr,
        wrapped: Expr,
        [assigned, updated]: [bool; 2],
        node: &impl Ranged,
    ) -> Result<Expr, String> {
        if self
            .types
            .source_method_site(wrapper.ty)
            .is_some_and(|(_, _, receiver)| receiver == Some(Type::BuiltinClass))
        {
            return Err(self.unsupported_builtin("updating a bound classmethod", node));
        }
        if !matches!(wrapper.ty, Type::Callable(_))
            || self.types.prefix_target(wrapper.ty).is_some()
            || self.types.wrapped_link_type(wrapper.ty) != self.types.wrapped_link_type(wrapped.ty)
        {
            return Err(error(
                self.source,
                node,
                "native wrapper links require two functions with the same callable signature",
            ));
        }
        self.wrapper_link.set(true);
        Ok(Expr {
            ty: wrapper.ty,
            kind: ExprKind::Builtin(
                Builtin::FunctionWrappedSet { assigned, updated },
                vec![wrapper, wrapped],
            ),
        })
    }

    pub(super) fn update_wrapper(&mut self, call: ast::ExprCall<'_>) -> Result<Expr, String> {
        let (scope, [wrapper, wrapped, _, _], copy) =
            self.wrapper_arguments(call, ["wrapper", "wrapped", "assigned", "updated"])?;
        Ok(scope.finish(self.attach_wrapped(wrapper, wrapped, copy, &call)?))
    }

    pub(super) fn wraps_config(
        &mut self,
        config: ast::ExprCall<'_>,
    ) -> Result<(calls::ArgumentScope, Expr, [bool; 2]), String> {
        let (scope, [wrapped, _, _], copy) =
            self.wrapper_arguments(config, ["wrapped", "assigned", "updated"])?;
        Ok((scope, wrapped, copy))
    }

    /// An immediate decorator application can consume the partial without exposing it.
    pub(super) fn apply_wraps(
        &mut self,
        config: ast::ExprCall<'_>,
        call: ast::ExprCall<'_>,
    ) -> Result<Expr, String> {
        let (scope, wrapped, copy) = self.wraps_config(config)?;
        let node = match (call.arguments().args(), call.arguments().keywords()) {
            (items0, items1)
                if let Some([node]) = items0.as_array()
                    && let Some([]) = items1.as_array() =>
            {
                node
            }
            (items0, items1)
                if let Some([]) = items0.as_array()
                    && let Some([key]) = items1.as_array()
                    && key.arg().as_deref() == Some("wrapper") =>
            {
                key.value()
            }
            _ => {
                return Err(error(
                    self.source,
                    &call,
                    "an immediate wraps decorator needs a single wrapper",
                ));
            }
        };
        let wrapper = self.expr(node)?;
        let result = self.attach_wrapped(wrapper, wrapped, copy, &call)?;
        if let Some([keyword]) = call.arguments().keywords().as_array() {
            // The stub calls this parameter `f`; the actual partial calls
            // update_wrapper, whose first parameter is named `wrapper`.
            self.graph
                .checked_missing_argument(self.module, call.range());
            self.graph
                .checked_keywords(self.module, std::iter::once(keyword.range()));
        }
        Ok(scope.finish(result))
    }

    /// Evaluate the callable, iterable and optional seed before acquiring the iterator.
    /// Without a seed, the first item becomes the accumulator without a callback.
    pub(super) fn reduce_call(&mut self, call: ast::ExprCall<'_>) -> Result<Expr, String> {
        let args = &call.arguments();
        let Some(([function, source], rest)) = args.args().split_first_chunk() else {
            return Err(error(
                self.source,
                &call,
                "reduce requires a function and an iterable",
            ));
        };
        let initial = match (rest, args.keywords()) {
            (items0, items1)
                if let Some([]) = items0.as_array()
                    && let Some([]) = items1.as_array() =>
            {
                None
            }
            (items0, items1)
                if let Some([initial]) = items0.as_array()
                    && let Some([]) = items1.as_array() =>
            {
                Some(initial)
            }
            (items0, items1)
                if let Some([]) = items0.as_array()
                    && let Some([kw]) = items1.as_array()
                    && kw.arg().as_deref() == Some("initial") =>
            {
                Some(kw.value())
            }
            _ => {
                return Err(error(
                    self.source,
                    &call,
                    "reduce accepts one optional initial value",
                ));
            }
        };

        // Only a fixed function name or a noncapturing lambda can defer type
        // inference until its arguments are known. Other expressions can rebind
        // names used by the iterable or initial value.
        let definition = match self.resolve(function) {
            Some(Binding::Definition(id)) => self.functions.get(&id).cloned(),
            _ => None,
        };
        let add = self.collection_binding(function)
            == Some(Binding::Intrinsic(Intrinsic::Named("operator.add")));
        let checked = if add
            || definition.is_some()
            || matches!(function.classify(), ast::ExprKind::Lambda(_))
        {
            None
        } else if let Some(binding) = self.local_function_binding(function) {
            Some(self.local_callback(binding, function)?)
        } else {
            Some(self.expr(function)?)
        };
        let parameter_hint = |i: usize| {
            checked
                .as_ref()
                .and_then(|f| self.types.signature(f.ty))
                .and_then(|(params, _)| params.get(i).copied())
                .or_else(|| {
                    definition.as_ref().and_then(|s| {
                        let p = s.params.get(i)?;
                        self.inference
                            .map_or(Some(p.ty), |inf| inf.parameter(s.id, i))
                    })
                })
        };
        let (acc_hint, item_hint) = (parameter_hint(0), parameter_hint(1));
        let mut body = Vec::new();
        let mut clear = Vec::new();
        let input = self.expansion_input(source, item_hint)?;
        let mut input = self.prepare_iteration(input, &source, false)?;
        self.hint_empty_iteration(&input, item_hint.or(acc_hint));
        let item = self.locals[input.value];
        body.append(&mut input.evaluate);
        clear.extend(&input.clear);
        let initial = initial
            .map(|initial| self.boolean_operand(initial, acc_hint.or(Some(item))))
            .transpose()?;
        let accumulator = initial.as_ref().map_or(item, |v| v.ty);
        let callback_slot = if add {
            None
        } else {
            let callback = if let Some(checked) = checked {
                checked
            } else if let ast::ExprKind::Lambda(lambda) = function.classify() {
                self.lambda_value(lambda, Some(vec![accumulator, item]), None)?
            } else {
                let signature = definition.unwrap();
                let expected = self.types.callable(vec![accumulator, item], accumulator);
                self.callable_value(&signature, None, Some(expected), &function)?
            };
            let slot = self.hidden(callback.ty);
            body.insert(0, Statement::Assign(slot, callback));
            clear.push(slot);
            Some(slot)
        };
        let result = self.hidden(accumulator);
        clear.push(result);
        let missing = if let Some(initial) = initial {
            body.push(Statement::Assign(result, initial));
            None
        } else {
            let slot = self.hidden(Type::Bool);
            body.push(Statement::Assign(slot, Expr::boolean(true)));
            clear.push(slot);
            Some(slot)
        };
        body.extend(
            self.expand_items(Iteration::Prepared(input), &call, |checker, item| {
                let step = if let Some(callback_slot) = callback_slot
                    && let Some((params, returns)) =
                        checker.types.signature(checker.locals[callback_slot])
                {
                    let [left, right] = params.as_slice() else {
                        return Err(error(
                            checker.source,
                            &function,
                            "reduce requires a binary callable",
                        ));
                    };
                    let args = ir::CallArgs::positional(vec![
                        checker.coerce(checker.local(result), *left, &function)?,
                        checker.coerce(item.clone(), *right, &function)?,
                    ]);
                    let value = Expr {
                        ty: returns,
                        kind: ExprKind::Invoke {
                            callable: Box::new(checker.local(callback_slot)),
                            args,
                        },
                    };
                    Statement::Assign(result, checker.coerce(value, accumulator, &function)?)
                } else if let Some(callback_slot) = callback_slot {
                    // Exact noncallable values are valid until a step actually calls one.
                    let name =
                        noncallable_type(checker.locals[callback_slot]).ok_or_else(|| {
                            error(
                                checker.source,
                                &function,
                                "unsupported reduce callback type",
                            )
                        })?;
                    type_error(&format!("'{name}' object is not callable"))
                } else {
                    let value = checker.binary_expr(
                        ast::Operator::Add,
                        checker.local(result),
                        item.clone(),
                        function,
                    )?;
                    Statement::Assign(result, checker.coerce(value, accumulator, &function)?)
                };
                Ok(vec![if let Some(slot) = missing {
                    Statement::If(
                        checker.local(slot),
                        vec![
                            Statement::Assign(result, item),
                            Statement::Assign(slot, Expr::boolean(false)),
                        ],
                        vec![step],
                    )
                } else {
                    step
                }])
            })?,
        );
        if let Some(slot) = missing {
            body.push(Statement::If(
                self.local(slot),
                vec![type_error(
                    "reduce() of empty iterable with no initial value",
                )],
                vec![],
            ));
        }
        Ok(Expr {
            ty: accumulator,
            kind: ExprKind::Scope {
                body,
                value: Box::new(self.local(result)),
                clear,
            },
        })
    }
}
