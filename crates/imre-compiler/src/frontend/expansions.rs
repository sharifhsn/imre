//! Eager display expansion keeps every copy before the following source entry.

use super::*;

pub(super) enum ExpansionSource {
    Value(Expr),
    Iteration(Iteration),
}

impl ExpansionSource {
    pub(super) fn into_iteration(
        self,
        checker: &mut Checker<'_>,
        source: ast::Expr<'_>,
    ) -> Result<Iteration, String> {
        match self {
            Self::Value(value) => checker.iteration_value(value, false, &source),
            Self::Iteration(input) => Ok(input),
        }
    }
}

impl Checker<'_> {
    /// Capture keyword values before constructing their dictionary. A later
    /// argument may mutate a previously captured value or raise an exception.
    fn keyword_dictionary(
        &mut self,
        call: ast::ExprCall<'_>,
        shape: Option<(Type, Type)>,
    ) -> Result<Expr, String> {
        if shape.is_some_and(|(key, _)| key != Type::Str) {
            return Err(error(
                self.source,
                &call,
                "dictionary keyword entries require string keys",
            ));
        }
        let expected = shape.map(|(_, value)| value);
        let mut scope = calls::ArgumentScope::default();
        let mut entries = Vec::with_capacity(call.arguments().keywords().len());
        for kw in call.arguments().keywords() {
            let name = kw.arg().ok_or_else(|| {
                error(
                    self.source,
                    &kw,
                    "dictionary keyword unpacking is unsupported",
                )
            })?;
            let item = match expected {
                Some(ty) => self.expr_expected(kw.value(), ty)?,
                None => self.expr(kw.value())?,
            };
            entries.push((unpacking::string(name.as_str()), scope.hold(self, item)));
        }
        let value = expected.unwrap_or_else(|| {
            let first = entries[0].1.ty;
            if entries.iter().all(|(_, item)| item.ty == first) {
                first
            } else {
                Type::ObjectValue
            }
        });
        let entries = entries
            .into_iter()
            .zip(call.arguments().keywords())
            .map(|((key, item), kw)| Ok((key, self.coerce(item, value, &kw.value())?)))
            .collect::<Result<Vec<_>, String>>()?;
        Ok(scope.finish(Expr {
            ty: self.types.dict(Type::Str, value),
            kind: ExprKind::dict_pairs(entries),
        }))
    }

    /// Only the freshly constructed mapping receives OrderedDict identity.
    pub(super) fn ordered_dict_constructor(
        &mut self,
        call: ast::ExprCall<'_>,
        shape: Option<(Type, Type)>,
    ) -> Result<Expr, String> {
        let mapping = self.dict_constructor(call, shape)?;
        let (key, value) = self.types.mapping(mapping.ty).expect("fresh dictionary");
        Ok(Expr {
            ty: self.types.ordered_dict(key, value),
            kind: ExprKind::Builtin(Builtin::OrderedDict, vec![mapping]),
        })
    }

    /// Copy stored entries into a fresh plain dictionary. A Counter's zero
    /// and a defaultdict's factory belong to the source rather than its copy.
    pub(super) fn dict_constructor(
        &mut self,
        call: ast::ExprCall<'_>,
        mut shape: Option<(Type, Type)>,
    ) -> Result<Expr, String> {
        if call.arguments().keywords().is_empty()
            && let Some([source]) = call.arguments().args().as_array()
            && let Some(Binding::Intrinsic(kind @ (Intrinsic::Environ | Intrinsic::EnvironBytes))) =
                self.resolve(source)
        {
            let bytes = kind == Intrinsic::EnvironBytes;
            let field = if bytes { Type::Bytes } else { Type::Str };
            if let Some((key, value)) = shape {
                self.expect(key, field, &source)?;
                self.expect(value, field, &source)?;
            }
            return Ok(self.environ_copy(bytes));
        }
        // A two-column zip supplies its own key and value types before the
        // constructor's result is checked against any enclosing annotation.
        if call.arguments().keywords().is_empty()
            && let Some([source @ ast::ExprKind::Call(zip)]) = call
                .arguments()
                .args()
                .as_array()
                .map(|nodes| nodes.map(|node| node.classify()))
            && zip.arguments().args().len() == 2
            && self.unshadowed_builtin(zip.func(), "zip")
        {
            let input = self.iteration_input(source.view(), None, false)?;
            let input = self.prepare_iteration(input, &source, false)?;
            let pair = self.dictionary_pair_types(&input, &source)?;
            self.check_dictionary_key(pair.0, &call)?;
            return self.collect_dictionary_pairs(call, call.range(), input, pair, pair);
        }
        let mut scope = calls::ArgumentScope::default();
        let mut sources = Vec::new();
        match call.arguments().args() {
            items0 if let Some([]) = items0.as_array() => {}
            items0 if let Some([source]) = items0.as_array() => {
                let input = if matches!(source.classify(), ast::ExprKind::Dict(_)) {
                    if shape.is_none()
                        && !call.arguments().keywords().is_empty()
                        && matches!(source.classify(), ast::ExprKind::Dict(dict) if dict.items().is_empty())
                    {
                        let keywords = self.keyword_dictionary(call, None)?;
                        let empty = self.expr_expected(source, keywords.ty)?;
                        scope.hold(self, empty);
                        return Ok(scope.finish(keywords));
                    }
                    Iteration::Container {
                        iterable: self
                            .boolean_operand(source, shape.map(|(k, v)| self.types.dict(k, v)))?,
                        items: false,
                    }
                } else {
                    let pair = shape.map(|(k, v)| self.types.tuple(vec![k, v]));
                    match self.expansion_source(source, pair, None)? {
                        ExpansionSource::Value(value)
                        | ExpansionSource::Iteration(Iteration::Container {
                            iterable: value,
                            items: false,
                        }) if value.ty == Type::Unrepresented
                            && self.unshadowed_builtin(call.func(), "dict") =>
                        {
                            return Err(self.unsupported_call(call));
                        }
                        input => input.into_iteration(self, source)?,
                    }
                };
                let Iteration::Container { ref iterable, .. } = input else {
                    return self.dictionary_from_pairs(call, source, input, shape);
                };
                let Some(fields) = self.types.mapping(iterable.ty) else {
                    return self.dictionary_from_pairs(call, source, input, shape);
                };
                if let Some((key, value)) = shape {
                    self.expect(key, fields.0, &source)?;
                    self.expect(value, fields.1, &source)?;
                }
                shape = Some(fields);
                sources.push(scope.hold(self, iterable.clone()));
            }
            _ => {
                return Err(error(
                    self.source,
                    &call,
                    "dict expects at most one positional source",
                ));
            }
        }
        if !call.arguments().keywords().is_empty() {
            let kw = self.keyword_dictionary(call, shape)?;
            if sources.is_empty() {
                return Ok(kw);
            }
            sources.push(scope.hold(self, kw));
        }
        let (key, value) = shape.ok_or_else(|| {
            error(
                self.source,
                &call,
                "an empty dictionary requires a concrete dict[K, V] context",
            )
        })?;
        Ok(self.plain_dictionary(scope, (key, value), sources))
    }

    /// Copy the stored entries into a new plain dictionary, independent of the source's class.
    pub(super) fn plain_dictionary(
        &mut self,
        mut scope: calls::ArgumentScope,
        (key, value): (Type, Type),
        mut sources: Vec<Expr>,
    ) -> Expr {
        let empty = Expr {
            ty: self.types.dict(key, value),
            kind: ExprKind::Dict(Vec::new()),
        };
        if sources.is_empty() {
            return empty;
        }
        let target = scope.hold(self, empty);
        sources.insert(0, target.clone());
        scope.hold(
            self,
            Expr {
                ty: Type::None,
                kind: ExprKind::Builtin(Builtin::DictUpdate, sources),
            },
        );
        scope.finish(target)
    }

    fn dictionary_pair_types(
        &self,
        input: &pipelines::Prepared,
        site: &impl Ranged,
    ) -> Result<(Type, Type), String> {
        match self.types.fields(self.locals[input.value]).as_deref() {
            Some(&[key, value]) => Ok((key, value)),
            _ => Err(error(
                self.source,
                site,
                "dict requires an iterable of key/value pairs",
            )),
        }
    }

    /// A generator acquires its outer iterator on creation. Its first item,
    /// like the first item of an ordinary iterable, is pulled after keywords.
    fn dictionary_from_pairs(
        &mut self,
        call: ast::ExprCall<'_>,
        source: ast::Expr<'_>,
        input: Iteration,
        shape: Option<(Type, Type)>,
    ) -> Result<Expr, String> {
        let input = self.prepare_iteration(input, &source, false)?;
        self.hint_empty_iteration(&input, shape.map(|(k, v)| self.types.tuple(vec![k, v])));
        let pair = self.dictionary_pair_types(&input, &source)?;
        let result = shape.unwrap_or(pair);
        if !self.types.table_key(result.0) {
            return Err(error(
                self.source,
                &source,
                "dict requires supported immutable keys",
            ));
        }
        self.collect_dictionary_pairs(call, source.range(), input, pair, result)
    }

    fn collect_dictionary_pairs(
        &mut self,
        call: ast::ExprCall<'_>,
        site: TextRange,
        mut input: pipelines::Prepared,
        (key, value): (Type, Type),
        (key_type, value_type): (Type, Type),
    ) -> Result<Expr, String> {
        let ty = self.types.dict(key_type, value_type);
        let target = self.hidden(ty);
        let mut clear = vec![target];
        let keywords = if call.arguments().keywords().is_empty() {
            None
        } else {
            let owner = self.hidden(ty);
            let entries = self.keyword_dictionary(call, Some((key_type, value_type)))?;
            input.evaluate.push(Statement::Assign(owner, entries));
            clear.push(owner);
            Some(owner)
        };
        input.evaluate.push(Statement::Assign(
            target,
            Expr {
                ty,
                kind: ExprKind::Dict(Vec::new()),
            },
        ));
        let mut body = self.expand_items(Iteration::Prepared(input), &site, |c, item| {
            if item.ty == Type::Unrepresented {
                return Err(c.unsupported_builtin("unpacking unknown dict entries", &site));
            }
            let key = c.coerce(
                Expr {
                    ty: key,
                    kind: ExprKind::Field(Box::new(item.clone()), 0),
                },
                key_type,
                &site,
            )?;
            let value = c.coerce(
                Expr {
                    ty: value,
                    kind: ExprKind::Field(Box::new(item), 1),
                },
                value_type,
                &site,
            )?;
            Ok(vec![Statement::assign_item(c.local(target), key, value)])
        })?;
        if let Some(owner) = keywords {
            body.push(Statement::Expr(Expr {
                ty: Type::None,
                kind: ExprKind::Builtin(
                    Builtin::DictUpdate,
                    vec![self.local(target), self.local(owner)],
                ),
            }));
        }
        Ok(Expr {
            ty,
            kind: ExprKind::Scope {
                body,
                value: Box::new(self.local(target)),
                clear,
            },
        })
    }

    /// Evaluate the receiver, source, and keyword arguments before updating any entry.
    pub(super) fn dict_update(
        &mut self,
        call: ast::ExprCall<'_>,
        receiver: Expr,
        key: Type,
        value: Type,
    ) -> Result<Expr, String> {
        if self.types.dictionary_fields(receiver.ty).is_some() {
            return Err(error(
                self.source,
                &call,
                "TypedDict.update requires checked field names and values",
            ));
        }
        let mut args = vec![receiver];
        self.mapping_update_sources(call, key, value, &mut args)?;
        Ok(Expr {
            ty: Type::None,
            kind: ExprKind::Builtin(Builtin::DictUpdate, args),
        })
    }

    pub(super) fn mapping_update_sources(
        &mut self,
        call: ast::ExprCall<'_>,
        key: Type,
        value: Type,
        args: &mut Vec<Expr>,
    ) -> Result<(), String> {
        let mapping = self.types.dict(key, value);
        match call.arguments().args() {
            items0 if let Some([]) = items0.as_array() => {}
            items0 if let Some([source]) = items0.as_array() => {
                args.push(self.expr_expected(source, mapping)?)
            }
            _ => {
                return Err(error(
                    self.source,
                    &call,
                    "update expects at most one positional mapping",
                ));
            }
        }
        if !call.arguments().keywords().is_empty() {
            args.push(self.keyword_dictionary(call, Some((key, value)))?);
        }
        Ok(())
    }

    /// Capture ordinary fields and expanded elements in source order. Keeping
    /// each reference also preserves identity if a later field mutates it.
    pub(super) fn expanded_tuple(
        &mut self,
        tuple: ast::ExprTuple<'_>,
        expected: Option<&[Type]>,
    ) -> Result<Expr, String> {
        let runtime_width = tuple.elts().iter().any(|entry| {
            let ast::ExprKind::Starred(star) = entry.classify() else {
                return false;
            };
            self.graph
                .session
                .tuple_spread_width(self.module, star.start())
                .is_none()
        });
        if runtime_width {
            if expected.is_some() {
                return Err(error(
                    self.source,
                    &tuple,
                    "a tuple display with runtime width cannot guarantee a fixed layout",
                ));
            }
            return self.collect_tuple(
                tuple.elts().iter().map(|entry| {
                    let spread = entry.as_starred_expr().map(|star| star.value());
                    (entry, spread)
                }),
                None,
            );
        }
        let mut scope = calls::ArgumentScope::default();
        let mut values = Vec::new();
        for entry in tuple.elts() {
            if let ast::ExprKind::Starred(star) = entry.classify() {
                let width = self
                    .graph
                    .session
                    .tuple_spread_width(self.module, star.start())
                    .ok_or_else(|| error(self.source, &star, "tuple spread has no fixed width"))?;
                // A literal is private until the display finishes. Its fields
                // can be captured directly, even when their native types differ.
                if let Some(items) = match star.value().classify() {
                    ast::ExprKind::Tuple(t) => Some(t.elts()),
                    ast::ExprKind::List(l) => Some(l.elts()),
                    _ => None,
                } {
                    for item in items.iter() {
                        let field = match expected.and_then(|fields| fields.get(values.len())) {
                            Some(&ty) => self.expr_expected(item, ty)?,
                            None => self.expr(item)?,
                        };
                        values.push(scope.hold(self, field));
                    }
                    continue;
                }
                let source = self.expr(star.value())?;
                let source = scope.hold(self, source);
                let fields = self.types.fields(source.ty);
                let element = self.types.element(source.ty);
                if fields.as_ref().is_some_and(|f| f.len() != width)
                    || fields.is_none() && element.is_none()
                {
                    return Err(error(
                        self.source,
                        &star,
                        "tuple spread requires a fixed tuple or list",
                    ));
                }
                for i in 0..width {
                    let field = if let Some(fields) = &fields {
                        Expr {
                            ty: fields[i],
                            kind: ExprKind::Field(Box::new(source.clone()), i),
                        }
                    } else {
                        Expr {
                            ty: element.unwrap(),
                            kind: ExprKind::Builtin(
                                Builtin::ListGet(None),
                                vec![source.clone(), Expr::integer(i)],
                            ),
                        }
                    };
                    let field = match expected.and_then(|fields| fields.get(values.len())) {
                        Some(&ty) => self.coerce(field, ty, &star)?,
                        None => field,
                    };
                    values.push(scope.hold(self, field));
                }
            } else {
                let value = match expected.and_then(|fields| fields.get(values.len())) {
                    Some(&ty) => self.expr_expected(entry, ty)?,
                    None => self.expr(entry)?,
                };
                values.push(scope.hold(self, value));
            }
        }
        if expected.is_some_and(|fields| fields.len() != values.len()) {
            return Err(error(
                self.source,
                &tuple,
                "tuple literal has the wrong number of fields",
            ));
        }
        Ok(scope.finish(Expr {
            ty: self.types.tuple(values.iter().map(|v| v.ty).collect()),
            kind: ExprKind::Tuple(values),
        }))
    }

    /// Capture each spread completely before evaluating the next entry. The entry
    /// retains its own diagnostic span when the iterable is inside a starred display.
    pub(super) fn collect_tuple<'a>(
        &mut self,
        entries: impl IntoIterator<Item = (ast::Expr<'a>, Option<ast::Expr<'a>>)>,
        generator_element: Option<Type>,
    ) -> Result<Expr, String> {
        let buffer = self.hidden(Type::TupleBuffer);
        let mut body = vec![Statement::Assign(
            buffer,
            Expr {
                ty: Type::TupleBuffer,
                kind: ExprKind::Builtin(Builtin::TupleBufferNew, vec![]),
            },
        )];
        let mut parts = Vec::new();
        let push = |checker: &Self, value: Expr| {
            Statement::Expr(Expr {
                ty: Type::None,
                kind: ExprKind::Builtin(
                    Builtin::TupleBufferPush,
                    vec![checker.local(buffer), value],
                ),
            })
        };
        for (entry, spread) in entries {
            if let Some(source) = spread {
                let input = if let ast::ExprKind::Generator(generator) = source.classify() {
                    self.tuple_generator_input(generator, generator_element)?
                } else {
                    self.expansion_input(source, None)?
                };
                if let Iteration::Container { iterable, .. } = &input {
                    let scalar = match iterable.ty {
                        Type::Int => Some("int"),
                        Type::Bool => Some("bool"),
                        Type::None => Some("NoneType"),
                        Type::Float => Some("float"),
                        _ => None,
                    };
                    if let Some(name) = scalar {
                        self.graph
                            .checked_dynamic_iteration(self.module, source.range());
                        let exception = Expr {
                            ty: Type::Exception,
                            kind: ExprKind::Exception {
                                kind: exception_kind("TypeError").unwrap(),
                                message: Some(Box::new(unpacking::string(format!(
                                    "Value after * must be an iterable, not {name}"
                                )))),
                            },
                        };
                        body.push(Statement::Expr(Expr {
                            ty: Type::None,
                            kind: ExprKind::Builtin(
                                Builtin::RaiseException,
                                vec![iterable.clone(), exception],
                            ),
                        }));
                        continue;
                    }
                }
                let fixed = matches!(&input, Iteration::Container { iterable, items: false } if self.types.fields(iterable.ty).is_some());
                body.extend(self.expand_items(input, &entry, |checker, value| {
                    parts.push((value.ty, !fixed));
                    Ok(vec![push(checker, value)])
                })?);
            } else {
                let value = self.expr(entry)?;
                parts.push((value.ty, false));
                body.push(push(self, value));
            }
        }
        let ty = self.types.display_tuple(parts);
        Ok(Expr {
            ty,
            kind: ExprKind::Scope {
                body,
                value: Box::new(Expr {
                    ty,
                    kind: ExprKind::Builtin(Builtin::TupleBufferFinish, vec![self.local(buffer)]),
                }),
                clear: vec![buffer],
            },
        })
    }

    /// Keep every converted item private until this exact-list extension can succeed.
    fn extend_exact_list(
        &mut self,
        target: Expr,
        source: Expr,
        node: &impl Ranged,
        owner: Option<&assignments::Container>,
    ) -> Result<Expr, String> {
        let extend = |target, snapshot| Expr {
            ty: Type::None,
            kind: ExprKind::Builtin(Builtin::ListExtendSnapshot, vec![target, snapshot]),
        };
        if target.ty == source.ty {
            if let Some(owner) = owner {
                owner.empty.set(false);
            }
            return Ok(extend(target, self.list_snapshot(source)));
        }
        let element = self.types.element(target.ty).unwrap();
        let saved = self.hidden(target.ty);
        let input = self.hidden(source.ty);
        let buffer = self.hidden(target.ty);
        let mut convert = vec![Statement::Assign(
            buffer,
            Expr {
                ty: self.locals[saved],
                kind: ExprKind::Builtin(Builtin::ListExtendBuffer, vec![self.local(saved)]),
            },
        )];
        convert.extend(self.expand_items(
            Iteration::Container {
                iterable: self.local(input),
                items: false,
            },
            node,
            |checker, value| {
                Ok(vec![Statement::Expr(Expr {
                    ty: Type::None,
                    kind: ExprKind::Builtin(
                        Builtin::Append,
                        vec![
                            checker.local(buffer),
                            checker.container_store(owner, false, value, element, node)?,
                        ],
                    ),
                })])
            },
        )?);
        convert.push(Statement::Expr(extend(
            self.local(saved),
            self.local(buffer),
        )));
        Ok(Expr {
            ty: Type::None,
            kind: ExprKind::Scope {
                body: vec![
                    Statement::Assign(saved, target),
                    Statement::Assign(input, source),
                    Statement::If(
                        self.test_truth(self.local(input), node)?,
                        convert,
                        Vec::new(),
                    ),
                ],
                value: Box::new(Expr::none()),
                clear: vec![buffer, input, saved],
            },
        })
    }

    /// Roots the receiver before its argument, and snapshots list aliases so
    /// extending a list by itself consumes only the original elements.
    pub(super) fn extend_list(
        &mut self,
        receiver: Expr,
        source: ast::Expr<'_>,
        method: Option<(ast::ExprAttribute<'_>, ast::ExprCall<'_>)>,
        append: Builtin,
    ) -> Result<Expr, String> {
        self.keep_module_list_layout(&receiver);
        let node = &method.map_or(source.range(), |(_, call)| call.range());
        let element = self.types.element(receiver.ty).unwrap();
        let allocation = self.inferred_storage(&receiver);
        let owner = allocation.as_deref();
        let hint =
            (owner.is_none() || self.empty_argument_type(source).is_some()).then_some(element);
        let declaration = self.value_declaration(&receiver);
        let input = if let Some(declaration) = declaration
            && matches!(
                source.classify(),
                ast::ExprKind::List(_) | ast::ExprKind::Tuple(_) | ast::ExprKind::Set(_)
            )
            && let Some(ty) = self.expansion_hint(source, element)
        {
            ExpansionSource::Value(self.expr_expected_from(source, ty, Some(declaration))?)
        } else {
            self.expansion_source(source, hint, None)
                .map_err(|e| match source.classify() {
                    ast::ExprKind::Generator(it) => e.expected_from(declaration, it.elt().range()),
                    ast::ExprKind::ListComp(it) => e.expected_from(declaration, it.elt().range()),
                    ast::ExprKind::SetComp(it) => e.expected_from(declaration, it.elt().range()),
                    _ => e,
                })?
        };
        let mut input = input.into_iteration(self, source)?;
        if let Iteration::Container {
            mut iterable,
            items: false,
        } = input
        {
            if matches!(append, Builtin::Append)
                && matches!(iterable.ty, Type::ListInt | Type::List(_))
            {
                return self.extend_exact_list(receiver, iterable, node, owner);
            }
            if iterable.ty == receiver.ty {
                iterable = self.list_snapshot(iterable);
            }
            input = Iteration::Container {
                iterable,
                items: false,
            };
        }
        let destination = self.hidden(receiver.ty);
        let mut body = vec![Statement::Assign(destination, receiver)];
        // CPython reserves space on acquiring an iterator with no length hint,
        // even when its first pull stops or raises. A reentrant sort observes it.
        let reserve = Statement::Expr(Expr {
            ty: Type::None,
            kind: ExprKind::Builtin(Builtin::ListExtendUnhinted, vec![self.local(destination)]),
        });
        let before = match &mut input {
            _ if !matches!(append, Builtin::Append) => Vec::new(),
            Iteration::Prepared(prepared) if let Some(list) = prepared.eager_list_at(&source) => {
                let mut eager = Vec::new();
                if matches!(self.locals[list.value], Type::ListInt | Type::List(_)) {
                    eager.push(Statement::Expr(self.extend_exact_list(
                        self.local(destination),
                        self.local(list.value),
                        node,
                        owner,
                    )?));
                    let next = std::mem::take(&mut prepared.next);
                    prepared.next = vec![Statement::If(
                        self.local(list.selected),
                        vec![Statement::Assign(prepared.ready, Expr::boolean(false))],
                        next,
                    )];
                }
                vec![Statement::If(
                    self.local(list.selected),
                    eager,
                    vec![reserve],
                )]
            }
            Iteration::Prepared(_)
                if !matches!(source.classify(), ast::ExprKind::Call(call)
                if self.unshadowed_builtin(call.func(), "reversed")) =>
            {
                vec![reserve]
            }
            Iteration::Container { iterable, .. }
                if matches!(
                    iterable.ty,
                    Type::TextIO
                        | Type::StringIO
                        | Type::BinaryIO
                        | Type::BytesIO
                        | Type::CsvReader(_)
                ) =>
            {
                vec![reserve]
            }
            _ => Vec::new(),
        };
        body.extend(
            self.expand_items_after(input, node, before, |checker, value| {
                Ok(vec![Statement::Expr(Expr {
                    ty: Type::None,
                    kind: ExprKind::Builtin(
                        append.clone(),
                        vec![
                            checker.local(destination),
                            checker.container_store(owner, false, value, element, node)?,
                        ],
                    ),
                })])
            })?,
        );
        Ok(Expr {
            ty: Type::None,
            kind: ExprKind::Scope {
                body,
                value: Box::new(Expr::none()),
                clear: vec![destination],
            },
        })
    }

    /// Uses destination context for newly constructed sources, without coercing
    /// an existing mutable container to a different element layout.
    pub(super) fn expansion_hint(&self, expression: ast::Expr<'_>, element: Type) -> Option<Type> {
        match expression.classify() {
            ast::ExprKind::List(_) | ast::ExprKind::ListComp(_) => Some(self.types.list(element)),
            ast::ExprKind::Tuple(tuple)
                if !tuple
                    .elts()
                    .iter()
                    .any(|value| matches!(value.classify(), ast::ExprKind::Starred(_))) =>
            {
                Some(self.types.tuple(vec![element; tuple.elts().len()]))
            }
            ast::ExprKind::Set(_) | ast::ExprKind::SetComp(_) => {
                let element = self.types.payload(element).unwrap_or(element);
                self.types
                    .table_key(element)
                    .then(|| self.types.set(element))
            }
            ast::ExprKind::Dict(dict) if dict.items().is_empty() => {
                let element = self.types.payload(element).unwrap_or(element);
                self.types
                    .table_key(element)
                    .then(|| self.types.dict(element, Type::None))
            }
            ast::ExprKind::Call(call)
                if call.arguments().args().is_empty() && call.arguments().keywords().is_empty() =>
            {
                match call.func().classify() {
                    ast::ExprKind::Name(name) if name.id() == "list" => {
                        Some(self.types.list(element))
                    }
                    ast::ExprKind::Name(name) if name.id() == "set" => {
                        let element = self.types.payload(element).unwrap_or(element);
                        self.types
                            .table_key(element)
                            .then(|| self.types.set(element))
                    }
                    ast::ExprKind::Name(name) if name.id() == "dict" => {
                        let element = self.types.payload(element).unwrap_or(element);
                        self.types
                            .table_key(element)
                            .then(|| self.types.dict(element, Type::None))
                    }
                    _ => None,
                }
            }
            ast::ExprKind::Named(value) => self.expansion_hint(value.value(), element),
            ast::ExprKind::If(value) => self
                .expansion_hint(value.body(), element)
                .or_else(|| self.expansion_hint(value.orelse(), element)),
            ast::ExprKind::BoolOp(value) => value
                .values()
                .iter()
                .find_map(|value| self.expansion_hint(value, element)),
            _ => None,
        }
    }

    /// Existing range/enumerate/items syntax remains confined to an eager
    /// consumer; no public iterator layout is introduced by display expansion.
    pub(super) fn expansion_input(
        &mut self,
        expression: ast::Expr<'_>,
        element: Option<Type>,
    ) -> Result<Iteration, String> {
        self.expansion_source(expression, element, None)?
            .into_iteration(self, expression)
    }

    pub(super) fn expansion_source(
        &mut self,
        expression: ast::Expr<'_>,
        element: Option<Type>,
        join: Option<&mut row_joins::RowJoin<'_>>,
    ) -> Result<ExpansionSource, String> {
        if join.is_some()
            && expression.is_list_comp_expr()
            && let Some(plan) = imre_ast::comprehension::Plan::from_expr(expression)
            && !plan.body_suspends()
        {
            let expected = self.expansion_hint(expression, Type::Str);
            return self
                .comprehension_display(&plan, comprehensions::Collector::Display(expected), join)
                .map(ExpansionSource::Value);
        }
        if let Some(input) = self.pipeline_input(expression, element, None, join)? {
            if let Iteration::Prepared(prepared) = &input {
                self.hint_empty_iteration(prepared, element);
            }
            return Ok(ExpansionSource::Iteration(input));
        }
        if let ast::ExprKind::Call(call) = expression.classify() {
            if self.resolve(call.func()).is_some() {
                // A constructor or factory can return an iterable record.
                // Feed it through the same acquisition path as a local.
                let iterable = self.expr(expression)?;
                if matches!(iterable.ty, Type::Class(id) if self.classes.has_record_iterator(id)) {
                    return self
                        .iteration_value(iterable, false, &expression)
                        .map(ExpansionSource::Iteration);
                }
                return Ok(ExpansionSource::Iteration(Iteration::Container {
                    iterable,
                    items: false,
                }));
            }
            if self.unshadowed_builtin(call.func(), "range") {
                return self
                    .iteration_input(expression, None, false)
                    .map(ExpansionSource::Iteration);
            }
            if let Some(method) = self.items_method(call) {
                let fields =
                    element.and_then(|ty| self.types.fields(self.types.payload(ty).unwrap_or(ty)));
                let hint = fields.as_deref().and_then(|fields| match fields {
                    [key, value] if self.types.table_key(*key) => {
                        Some(self.types.dict(*key, *value))
                    }
                    _ => None,
                });
                let receiver = self.boolean_operand(method.value(), hint)?;
                return self.items_source(call, method, receiver)?.ok_or_else(|| {
                    error(self.source, &call, "items() requires a concrete dictionary")
                });
            }
        }
        let hint = element.and_then(|element| self.expansion_hint(expression, element));
        self.iteration_expression(expression, hint)
            .map(ExpansionSource::Value)
    }

    fn items_method<'a>(&self, call: ast::ExprCall<'a>) -> Option<ast::ExprAttribute<'a>> {
        let method = call.func().as_attribute_expr()?;
        (method.attr().as_str() == "items" && self.class_reference(method.value()).is_none())
            .then_some(method)
    }

    /// A mapping supplies its key/value cursor directly. An override returns an ordinary
    /// value, which belongs to its consumer (including the mapping form of dict(value)).
    fn items_source(
        &mut self,
        call: ast::ExprCall<'_>,
        method: ast::ExprAttribute<'_>,
        receiver: Expr,
    ) -> Result<Option<ExpansionSource>, String> {
        let source = if receiver.ty == Type::Unrepresented
            || (receiver.ty == Type::JsonObject && call.arguments().is_empty())
        {
            return Err(self.unsupported_call(call));
        } else if let Type::Class(class) = receiver.ty {
            ExpansionSource::Value(self.iteration_method_call(call, method, class, receiver)?)
        } else if self.dict_or_record(receiver.ty).is_some() {
            ExpansionSource::Iteration(Iteration::Prepared(
                self.dict_or_record_items(receiver, method, call)?,
            ))
        } else {
            let iterable = if matches!(receiver.ty, Type::Document(_)) {
                self.document_map(documents::map_receiver(
                    ir::DocumentOp::ItemsReceiver,
                    receiver,
                ))
            } else {
                receiver
            };
            let iterable = read_only_mappings::iteration_owner(iterable);
            if self.types.mapping(iterable.ty).is_none() {
                return Ok(None);
            }
            if !call.arguments().is_empty() {
                return Err(error(self.source, &call, "dict.items() takes no arguments"));
            }
            ExpansionSource::Iteration(Iteration::Container {
                iterable,
                items: true,
            })
        };
        Ok(Some(source))
    }

    pub(super) fn iteration_source(
        &mut self,
        expression: ast::Expr<'_>,
    ) -> Result<Iteration, String> {
        if let ast::ExprKind::Call(call) = expression.classify()
            && let Some(method) = self.items_method(call)
        {
            let receiver = self.expr(method.value())?;
            if let Some(source) = self.items_source(call, method, receiver)? {
                return source.into_iteration(self, expression);
            }
        }
        let value = self.iteration_expression(expression, None)?;
        self.iteration_value(self.json_iteration(value), false, &expression)
    }

    /// Fixed tuples copy directly from rooted fields. Other sources share the
    /// normal iteration lowering with one private target that cannot escape.
    pub(super) fn expand_items(
        &mut self,
        input: Iteration,
        node: &impl Ranged,
        consume: impl FnMut(&mut Self, Expr) -> Result<Vec<Statement>, String>,
    ) -> Result<Vec<Statement>, String> {
        self.expand_items_after(input, node, Vec::new(), consume)
    }

    /// Remaining consumer arguments run after iterator acquisition, even for
    /// an empty source. Fixed tuples hold their original fields through effects.
    pub(super) fn expand_items_after(
        &mut self,
        input: Iteration,
        node: &impl Ranged,
        before_iteration: Vec<Statement>,
        mut consume: impl FnMut(&mut Self, Expr) -> Result<Vec<Statement>, String>,
    ) -> Result<Vec<Statement>, String> {
        if let Iteration::Container {
            iterable,
            items: false,
        } = &input
            && let Some(fields) = self.types.fields(iterable.ty)
        {
            let captured = self.hidden(iterable.ty);
            let mut body = vec![Statement::Assign(captured, iterable.clone())];
            body.extend(before_iteration);
            for (index, ty) in fields.into_iter().enumerate() {
                body.extend(consume(
                    self,
                    Expr {
                        ty,
                        kind: ExprKind::Field(Box::new(self.local(captured)), index),
                    },
                )?);
            }
            return Ok(vec![Statement::Scope {
                body,
                clear: vec![captured],
            }]);
        }
        // The spelling is not a Python identifier, so no source binding can
        // collide with this target even when expansion is nested.
        let name = format!("@expansion{}", self.locals.len());
        let mut builder = ast::Builder::for_rewrite();
        let id = syntax::name(&mut builder, node.range(), &name, ast::ExprContext::Store);
        let target = builder.finish_tree(id);
        let (body, _) = self.lower_iteration_after(
            (target.root(), None),
            input,
            Default::default(),
            before_iteration,
            None,
            |checker, body| {
                let slot = checker.names[&name];
                let statements = consume(checker, checker.local(slot))?;
                if statements.is_empty() && checker.discarded_function_body() {
                    return Ok(false);
                }
                statements::append_block(body, statements);
                // Builtin consumers release each yielded item before requesting
                // the next one. Keeping this private target alive could alter
                // file finalization or make an iterator's tuple cache shared.
                body.push(Statement::Clear(slot));
                Ok(true)
            },
        )?;
        let target = self.names.remove(&name).unwrap();
        Ok(vec![Statement::Scope {
            body,
            clear: vec![target],
        }])
    }

    /// Promotes copied values into the destination layout at each insertion.
    pub(super) fn expansion_insert(
        &mut self,
        result: usize,
        element: &mut Option<Type>,
        value: Expr,
        is_set: bool,
        node: &impl Ranged,
    ) -> Result<Vec<Statement>, String> {
        let ty = *element.get_or_insert(value.ty);
        if is_set && !self.types.table_key(ty) {
            return Err(error(
                self.source,
                node,
                "set elements must be int, str, bytes, Path, or immutable scalar tuples",
            ));
        }
        let value = self.coerce(value, ty, node)?;
        self.locals[result] = if is_set {
            self.types.set(ty)
        } else {
            self.types.list(ty)
        };
        if self.discarded_function_body() {
            return Ok(Vec::new());
        }
        Ok(vec![Statement::Expr(Expr {
            ty: Type::None,
            kind: ExprKind::Builtin(
                if is_set {
                    Builtin::SetAdd
                } else {
                    Builtin::Append
                },
                vec![self.local(result), value],
            ),
        })])
    }

    /// A display owns its destination across all source evaluation and iterator
    /// failures, while source-level walrus bindings retain their usual lifetime.
    pub(super) fn expanded_sequence(
        &mut self,
        values: ast::NodeList<'_, ast::kind::Expr>,
        mut element: Option<Type>,
        is_set: bool,
        node: &impl Ranged,
    ) -> Result<Expr, String> {
        if !is_set
            && let Some([ast::ExprKind::Starred(starred)]) = values
                .as_array()
                .map(|nodes| nodes.map(|node| node.classify()))
            && let Some(list) = self.collect_lazy_list(starred.value(), element)?
        {
            return Ok(list);
        }
        let mut result = is_set.then(|| self.hidden(Type::None));
        let mut prefix = Vec::new();
        let mut body = Vec::new();
        for expression in values {
            if let ast::ExprKind::Starred(starred) = expression.classify() {
                let Some(input) = {
                    let input = self.expansion_input(starred.value(), element)?;
                    match input {
                        Iteration::Container {
                            iterable,
                            items: false,
                        } if result.is_none()
                            && matches!(iterable.ty, Type::ListInt | Type::List(_))
                            && self
                                .types
                                .element(iterable.ty)
                                .is_some_and(|ty| element.is_none_or(|dst| dst == ty)) =>
                        {
                            element = self.types.element(iterable.ty);
                            let spread = Expr {
                                ty: iterable.ty,
                                kind: ExprKind::Builtin(Builtin::ListSpread, vec![iterable]),
                            };

                            prefix.push(spread);
                            Ok(None)
                        }
                        input => Ok::<_, Failure>(Some(input)),
                    }
                }?
                else {
                    continue;
                };
                let result = *result.get_or_insert_with(|| self.hidden(Type::None));
                body.extend(self.expand_items(input, &expression, |checker, value| {
                    checker.expansion_insert(result, &mut element, value, is_set, &expression)
                })?);
            } else {
                let value = if let Some(element) = element {
                    self.expr_expected(expression, element)?
                } else {
                    self.expr(expression)?
                };
                let Some(result) = result else {
                    let expected = *element.get_or_insert(value.ty);
                    prefix.push(self.coerce(value, expected, &expression)?);
                    continue;
                };
                body.extend(self.expansion_insert(
                    result,
                    &mut element,
                    value,
                    is_set,
                    &expression,
                )?);
            }
        }
        let element = element.or((!is_set).then_some(Type::Int)).ok_or_else(|| {
            error(
                self.source,
                node,
                "an empty set requires a concrete set[T] context",
            )
        })?;
        if is_set && !self.types.table_key(element) {
            return Err(error(
                self.source,
                node,
                "set elements must be int, str, bytes, Path, or immutable scalar tuples",
            ));
        }
        let (ty, initial) = if is_set {
            (
                self.types.set(element),
                ExprKind::Set {
                    element,
                    values: Vec::new(),
                },
            )
        } else {
            (self.types.list(element), ExprKind::List(prefix))
        };
        let Some(result) = result else {
            return Ok(Expr { ty, kind: initial });
        };
        self.locals[result] = ty;
        body.insert(0, Statement::Assign(result, Expr { ty, kind: initial }));
        Ok(Expr {
            ty,
            kind: ExprKind::Scope {
                body,
                value: Box::new(self.local(result)),
                clear: vec![result],
            },
        })
    }

    /// Copies mapping entries with the existing ordered iterator, without
    /// allocating an intermediate tuple for each key/value pair.
    fn expand_mapping(
        &mut self,
        result: usize,
        source: Expr,
        destination: (Type, Type),
        node: &impl Ranged,
    ) -> Result<Statement, String> {
        let (key_type, value_type) = self.types.mapping(source.ty).ok_or_else(|| {
            error(
                self.source,
                node,
                "dictionary expansion requires a concrete dictionary",
            )
        })?;
        self.expect(destination.0, key_type, node)?;
        let source_slot = self.hidden(source.ty);
        let iterator = self.hidden(Type::Iterator);
        let key = self.hidden(key_type);
        let value = self.hidden(value_type);
        let ready = self.hidden(Type::Bool);
        let value_expr = self.coerce(self.local(value), destination.1, node)?;
        let body = vec![
            Statement::IterNext {
                kind: crate::ir::IterNextKind::Generic,
                iterator,
                key,
                value: Some(value),
                ready,
            },
            pipelines::Prepared::exhaust_if_empty(self.local(ready)),
            Statement::assign_item(self.local(result), self.local(key), value_expr),
            Statement::Clear(key),
            Statement::Clear(value),
        ];
        Ok(Statement::Scope {
            body: vec![
                Statement::Assign(source_slot, source),
                Statement::Assign(
                    iterator,
                    Expr {
                        ty: Type::Iterator,
                        kind: ExprKind::Builtin(
                            Builtin::DictIter(true),
                            vec![self.local(source_slot)],
                        ),
                    },
                ),
                Statement::While(Expr::boolean(true), body, Vec::new()),
            ],
            clear: vec![source_slot, iterator, key, value],
        })
    }

    /// Widen only the entries in a new, exact dictionary, leaving aliases of the source intact.
    pub(super) fn fresh_mapping_copy(
        &mut self,
        source: Expr,
        (key, value): (Type, Type),
        at: &impl Ranged,
    ) -> Result<Expr, String> {
        let ty = self.types.dict(key, value);
        if source.ty == ty {
            return Ok(Expr {
                ty,
                kind: ExprKind::Builtin(Builtin::DictCopy, vec![source]),
            });
        }
        let input = self.hidden(source.ty);
        let result = self.hidden(ty);
        let init = Expr {
            ty,
            kind: ExprKind::Dict(Vec::new()),
        };
        Ok(Expr {
            ty,
            kind: ExprKind::Scope {
                body: vec![
                    Statement::Assign(input, source),
                    Statement::Assign(result, init),
                    self.expand_mapping(result, self.local(input), (key, value), at)?,
                ],
                value: Box::new(self.local(result)),
                clear: vec![result, input],
            },
        })
    }

    /// Each ordinary key is evaluated before its value, and each expansion is
    /// exhausted before the next entry. Existing keys keep their first position.
    pub(super) fn expanded_dictionary(
        &mut self,
        dict: ast::ExprDict<'_>,
        mut types: Option<(Type, Type)>,
    ) -> Result<Expr, String> {
        let result = self.hidden(Type::None);
        let mut body = Vec::new();
        for item in dict.items() {
            if let Some(key) = &item.key {
                let key_expr = if let Some((key_type, _)) = types {
                    self.expr_expected(*key, key_type)?
                } else {
                    self.expr(*key)?
                };
                if !self.types.table_key(key_expr.ty) {
                    return Err(error(
                        self.source,
                        &key,
                        "dictionary keys must be int, str, bytes, Path, or immutable scalar tuples",
                    ));
                }
                let value = if let Some((_, value_type)) = types {
                    self.expr_expected(item.value, value_type)?
                } else {
                    self.expr(item.value)?
                };
                let (key_type, value_type) = *types.get_or_insert((key_expr.ty, value.ty));
                self.locals[result] = self.types.dict(key_type, value_type);
                body.push(Statement::SetItem(
                    ir::ItemOrder::Display,
                    self.local(result),
                    key_expr,
                    value,
                ));
            } else {
                let hint = types.map(|(key, value)| self.types.dict(key, value));
                let value = self.boolean_operand(item.value, hint)?;
                let mapping = self.types.mapping(value.ty).ok_or_else(|| {
                    error(
                        self.source,
                        &item.value,
                        "dictionary expansion requires a concrete dictionary",
                    )
                })?;
                let destination = *types.get_or_insert(mapping);
                self.locals[result] = self.types.dict(destination.0, destination.1);
                body.push(self.expand_mapping(result, value, destination, &item.value)?);
            }
        }
        let (key, value) = types.expect("expanded dictionary has at least one entry");
        let ty = self.types.dict(key, value);
        body.insert(
            0,
            Statement::Assign(
                result,
                Expr {
                    ty,
                    kind: ExprKind::Dict(Vec::new()),
                },
            ),
        );
        Ok(Expr {
            ty,
            kind: ExprKind::Scope {
                body,
                value: Box::new(self.local(result)),
                clear: vec![result],
            },
        })
    }
}
