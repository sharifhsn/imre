//! Exact function values can own a fixed context. Indirect calls retain
//! their callee before evaluating arguments and keep a closed target set.

use super::*;

/// Projecting a function whose annotation omitted its arguments is safe
/// only when every function that entered that storage has exactly the
/// requested ABI. There is no change to the record or its code pointer.
#[derive(Default)]
pub(super) struct FunctionViews {
    pub(super) stored: HashSet<Type>,
    required: HashSet<Type>,
    boxed: HashSet<Type>,
}

impl FunctionViews {
    pub(super) fn record(&mut self, value: &Expr) {
        if let ExprKind::Builtin(Builtin::BoxValue, args) = &value.kind
            && let [source] = args.as_slice()
            && matches!(source.ty, Type::Callable(_))
        {
            self.boxed.insert(source.ty);
        }
        if let ExprKind::Builtin(Builtin::RecordView, args) = &value.kind
            && let [operand] = args.as_slice()
        {
            match (operand.ty, value.ty) {
                (source @ Type::Callable(_), Type::FunctionValue) => {
                    self.stored.insert(source);
                }
                (Type::FunctionValue, target @ Type::Callable(_)) => {
                    self.required.insert(target);
                }
                _ => {}
            }
        }
    }

    pub(super) fn verify(
        &self,
        targets: &crate::callables::TargetCollector,
        source: impl Fn(usize) -> bool,
        positional: impl Fn(usize) -> bool,
    ) -> StdResult<(), String> {
        if self
            .boxed
            .iter()
            .any(|&ty| !targets.plain_sources(ty, &source))
        {
            return Err("erased callable values require plain synchronous source functions".into());
        }
        if self
            .stored
            .iter()
            .any(|&ty| !targets.plain_sources(ty, &source))
        {
            return Err(
                "Callable[..., Any] storage requires plain synchronous source functions".into(),
            );
        }
        // A variadic pack or keyword-only slot can have the same word
        // layout as a positional parameter. It still needs source binding.
        if !self.required.is_empty()
            && self.stored.iter().any(|&ty| {
                targets
                    .stored_targets(ty)
                    .any(|target| !positional(target.function))
            })
        {
            return Err(
                "an erased variadic or keyword-only source requires argument binding".into(),
            );
        }
        if !self.required.is_empty() && (self.stored.len() != 1 || self.required != self.stored) {
            return Err(
                "Callable[..., Any] needs one proven matching signature before a call".into(),
            );
        }
        Ok(())
    }
}

pub(super) enum FixedLen {
    Builtin,
    /// Keep the global read so initializer ordering is checked.
    Global,
}

impl Signature {
    pub(super) fn positional_declaration(
        &self,
        index: usize,
        item: Type,
        arity: usize,
    ) -> Option<TypeDeclaration> {
        if self.params.len() != arity
            || !self.params.iter().all(|p| p.kind.accepts_positional())
            || self.params.get(index)?.ty != item
        {
            return None;
        }
        self.parameter_declaration(index)
    }
}

impl Checker<'_> {
    /// An unconditional initializer call supplies concrete callback types.
    pub(super) fn fixed_callback_call(&self, call: ast::ExprCall<'_>) -> bool {
        self.in_entry_module()
            && self.reachable
            && self
                .graph
                .session
                .operand_types(self.module)
                .unconditional_module_call(call)
    }

    /// An inferred callable layout needs a single source target to own its contract.
    pub(super) fn callback_signature(&self, operand: ast::Expr<'_>) -> Option<&Signature> {
        if let Some(binding) = self.local_function_binding(operand) {
            return Some(&binding.target(self.source, &operand).ok()?.signature);
        }
        let types = self.graph.session.operand_types(self.module);
        self.functions.get(&types.function_declaration(operand)?)
    }

    pub(super) fn item_declaration(
        &self,
        operand: ast::Expr<'_>,
        value: &Expr,
        item: Type,
    ) -> Option<TypeDeclaration> {
        self.value_declaration(value).or_else(|| {
            self.callback_signature(operand)?
                .positional_declaration(0, item, 1)
        })
    }

    /// An eager consumer gets the items in a nonempty literal sequence without
    /// consulting live mutable storage or running another iterable's protocol.
    pub(super) fn literal_callback_items(&self, source: ast::Expr<'_>) -> bool {
        let values = match source.classify() {
            ast::ExprKind::List(list) => &list.elts(),
            ast::ExprKind::Tuple(tuple) => &tuple.elts(),
            _ => return false,
        };
        !values.is_empty()
            && crate::modules::inert_literal(source)
            && self
                .graph
                .session
                .unreachable_range(self.module, source.range())
                .is_none()
    }
}

/// A callable signature is not a storage edge. A bound receiver can be one,
/// so writable storage needs a separate proof over the constructed targets.
pub(super) fn contains_callable(mut ty: Type, types: &Types) -> bool {
    let mut pending = Vec::new();
    let mut seen = HashSet::new();
    loop {
        // The declaration reader boxes only owners proven to be noncapturing.
        if !matches!(ty, Type::AnnotationValue(_)) && types.constructor_base(ty).is_none() {
            if matches!(ty, Type::Callable(_))
                && !types.is_plain_callback(ty)
                && !types.is_stored_factory(ty)
            {
                return true;
            }
            let children = types.children(ty);
            if let [only] = children.as_slice() {
                ty = *only;
                continue;
            }
            // Two slots can refer to the same interned shape at every depth.
            if !children.is_empty() && seen.insert(ty) {
                pending.extend(children);
            }
        }
        let Some(next) = pending.pop() else {
            return false;
        };
        ty = next;
    }
}

pub(super) fn invalid_aggregate(ty: Type, types: &Types) -> bool {
    if matches!(
        ty,
        Type::Callable(_) | Type::ForwardRef(_) | Type::AnnotationValue(_) | Type::CmpKey(..)
    ) || types.record_or_callback(ty)
        // A tagged text/function local is a single owned word. A
        // containing record or list still requires the escape proof.
        || matches!(types.members(ty).as_deref(), Some([Type::Str, Type::Callable(_)]))
        || types.is_partial_frame(ty)
        || types.is_dispatch_registry(ty)
    {
        false
    } else if matches!(ty, Type::VarTuple(_)) {
        // A completed display cannot acquire a reference to itself. Its fields
        // own the same callable records as locals; mutable containers and class
        // fields still reject storing the tuple through contains_callable().
        types
            .children(ty)
            .into_iter()
            .any(|field| invalid_aggregate(field, types))
    } else if let Some(payload) = types.payload(ty) {
        invalid_aggregate(payload, types)
    } else {
        types
            .children(ty)
            .into_iter()
            .any(|ty| contains_callable(ty, types))
    }
}

/// Fixed slots may hold a positional function directly, behind an optional
/// guard, or in a homogeneous list. Defer the no-receiver proof until all
/// adapters and bound methods have been seen, including writes through aliases.
pub(super) fn field_signature(ty: Type, types: &Types) -> Option<Type> {
    let item = types
        .payload(ty)
        .or_else(|| types.element(ty))
        .unwrap_or(ty);
    types
        .value_callback(ty)
        .or_else(|| types.is_synchronous_callback(item).then_some(item))
}

pub(super) fn list_signature(ty: Type, types: &Types) -> Option<Type> {
    let item = types.element(ty)?;
    types.is_synchronous_callback(item).then_some(item)
}

/// An ordinary dictionary and its read-only Mapping view share the
/// same storage. Validate writes to the owner even when it has aliases.
pub(super) fn handler_signature(ty: Type, types: &Types) -> Option<Type> {
    let (_, item) = types
        .plain_dict(ty)
        .or_else(|| types.read_only_entries(ty))?;
    types.is_synchronous_callback(item).then_some(item)
}

#[derive(Default)]
pub(super) struct DictionaryWrites {
    pub(super) display: bool,
    pub(super) needs_targets: bool,
}

/// Check inferred displays and annotations while visiting the function's call and frame uses.
pub(super) fn validate_storage(
    function: &ir::Function,
    types: &Types,
    dictionaries: &mut HashMap<Type, DictionaryWrites>,
    stored_callbacks: &mut HashSet<Type>,
    mut visit: impl FnMut(&Expr),
) -> std::result::Result<(), String> {
    let mut unsupported = |ty| {
        if let Some(item) = list_signature(ty, types).or_else(|| types.value_callback(ty)) {
            stored_callbacks.insert(item);
            return false;
        }
        invalid_aggregate(ty, types) && handler_signature(ty, types).is_none()
    };
    // The declared return layout alone stores no value. Actual returned values
    // are visited below; a function that only raises need not allocate that layout.
    let mut invalid = function.locals.iter().copied().any(&mut unsupported);
    let signature =
        |dict| handler_signature(dict, types).filter(|&item| !types.is_plain_callback(item));
    // A source singleton has no bound receiver. A cached adapter owns extra
    // context even when coerced to the same positional signature.
    let fixed = |value: &Expr| {
        let entry = match &value.kind {
            ExprKind::Builtin(
                Builtin::DefaultCallable(_) | Builtin::BoxedResultCallable(_),
                args,
            ) => &args[0],
            _ => value,
        };
        matches!(entry.kind, ExprKind::Builtin(Builtin::StaticFunction(id), _)
        if types.cache_adapter(id).is_none())
    };
    ir::walk_nodes(&function.body, &mut |node, parent| {
        let mut insert = |dict, value: &Expr| {
            if let Some(item) = signature(dict)
                && !fixed(value)
            {
                dictionaries.entry(item).or_default().needs_targets = true;
            }
        };
        let value = match node {
            ir::Node::Statement(Statement::SetItem(_, dict, _, value)) => {
                insert(dict.ty, value);
                return;
            }
            ir::Node::Statement(_) => return,
            ir::Node::Expression(value) => value,
        };
        visit(value);
        // A framed call's sole operand is its private argument record.
        if !matches!(parent.map(|p| &p.kind), Some(ExprKind::Builtin(op, _)) if op.takes_call_frame())
        {
            invalid |= unsupported(value.ty);
            match &value.kind {
                // An empty typed display establishes an owner too. Stores
                // through its aliases still require a closed target set.
                ExprKind::Dict(entries) => {
                    if let Some(item) = signature(value.ty) {
                        let writes = dictionaries.entry(item).or_default();
                        writes.display = true;
                        writes.needs_targets |= entries.iter().any(|entry| !fixed(&entry.value));
                    }
                }
                ExprKind::Builtin(Builtin::DictSetDefault, args) => insert(args[0].ty, &args[2]),
                _ => {}
            }
        }
    });
    if invalid {
        Err("callable values cannot be stored in containers or tuples".into())
    } else {
        Ok(())
    }
}

/// Synchronous or cold indirect calls both have a closed possible target set.
pub(super) fn invoked_signature(value: &Expr) -> Option<Type> {
    match &value.kind {
        ExprKind::Invoke { callable, .. } => Some(callable.ty),
        ExprKind::Builtin(
            Builtin::Process(
                ir::ProcessOperation::IndirectCoroutine { signature, .. }
                | ir::ProcessOperation::ThreadNew { signature, .. }
                | ir::ProcessOperation::PoolSubmit { signature, .. },
                _,
            ),
            _,
        ) => Some(*signature),
        _ => None,
    }
}

pub(super) const EAGER_CALLBACK_ABI: &str = "an Awaitable callback must be defined with async def";

pub(super) fn validate_targets(
    functions: &[ir::Function],
    types: &Types,
    targets: &crate::callables::SourceTargets,
) -> std::result::Result<(), Report> {
    // A cold callback adapter executes an async body and returns the awaited
    // result. An eager factory returns a coroutine object through a different ABI.
    for (signature, candidates) in targets {
        let (_, returns) = types.signature(*signature).unwrap();
        if matches!(returns, Type::Coroutine(_))
            && candidates
                .iter()
                .any(|target| functions[target.function].returns == returns)
        {
            return Err(
                Report::from(EAGER_CALLBACK_ABI).classified(Kind::UnsupportedRepresentation)
            );
        }
    }
    Ok(())
}

impl Signature {
    fn callable_type(&self, checker: &Checker<'_>, skip: usize) -> Type {
        let returns = checker.published_return(self);
        checker.types.callable(
            self.params[skip..].iter().map(|p| p.ty).collect(),
            if self.asynchronous {
                checker.types.coroutine(returns)
            } else {
                returns
            },
        )
    }

    /// A plain synchronous function can fill an omitted positional
    /// suffix (and trailing keyword-only defaults) without a second
    /// evaluation of a Python expression or a captured mutable owner.
    pub(super) fn callable_defaults(&self, used: usize) -> bool {
        fn scalar(expr: &Expr) -> bool {
            match &expr.kind {
                ExprKind::Int(_)
                | ExprKind::Bool(_)
                | ExprKind::Str(_)
                | ExprKind::Bytes(_)
                | ExprKind::Float(_)
                | ExprKind::None => true,
                ExprKind::Present(value) | ExprKind::Absent(value) => scalar(value),
                _ => false,
            }
        }
        !self.asynchronous
            && self.method.is_none()
            && used < self.params.len()
            && self.params[..used]
                .iter()
                .all(|p| p.kind.accepts_positional() && !p.sign_only)
            && self.params[used..].iter().all(|p| {
                !matches!(p.kind, ParameterKind::Variadic | ParameterKind::KeywordRest)
                    && p.default
                        .as_ref()
                        .is_some_and(|d| scalar(d) && d.ty == p.ty)
            })
    }

    fn has_defaults_after_receiver(&self) -> bool {
        self.params
            .iter()
            .skip(1)
            .any(|param| param.default.is_some())
    }
}

impl<'a> Checker<'a> {
    /// A saved method keeps the source signature that originally bound its receiver.
    pub(super) fn saved_method(&self, ty: Type) -> Option<(&'a Signature, Option<Type>)> {
        let (class, index, receiver) = self.types.source_method_site(ty)?;
        let method = &self.classes.declarations.definitions[class].methods[index];
        Some((&self.classes.methods[class][method.name.as_str()], receiver))
    }

    /// A native adapter carries the original call edge and coerces its return
    /// in the caller's layout, without adding a Python source frame.
    pub(super) fn call_result_adapter(
        &self,
        params: Vec<Type>,
        target: usize,
        returns: Type,
        at: &impl Ranged,
        call: impl FnOnce(ir::CallArgs) -> Result<Expr, String>,
    ) -> Result<usize, String> {
        let args = params
            .iter()
            .enumerate()
            .map(|(slot, &ty)| Expr::local(slot, ty))
            .collect();
        let result = self.coerce(call(ir::CallArgs::positional(args))?, returns, at)?;
        Ok(self.returning_adapter(params, returns, result, HashSet::from([target])))
    }

    /// Give a native method a positional signature and capture its receiver when present.
    pub(super) fn builtin_callable(
        &mut self,
        receiver: Option<Expr>,
        builtin: Builtin,
        parameters: Vec<Type>,
        returns: Type,
    ) -> Expr {
        let mut locals: Vec<_> = receiver.iter().map(|value| value.ty).collect();
        locals.extend(&parameters);
        let mut arguments: Vec<_> = locals
            .iter()
            .enumerate()
            .map(|(slot, &ty)| Expr::local(slot, ty))
            .collect();
        // Membership IR takes the needle first, while a saved method binds its receiver first.
        if matches!(builtin, Builtin::SetContains) {
            arguments.swap(0, 1);
        }
        let result = Expr {
            ty: returns,
            kind: ExprKind::Builtin(builtin, arguments),
        };
        let id = self.returning_adapter(locals, returns, result, HashSet::new());
        Expr {
            ty: self.types.callable(parameters, returns),
            kind: ExprKind::Callable {
                function: id,
                receiver: receiver.map(Box::new),
            },
        }
    }

    /// Adapters use the selected function's receiver and the ordinary positional
    /// call ABI without adding a Python source frame.
    pub(super) fn returning_adapter(
        &self,
        locals: Vec<Type>,
        returns: Type,
        result: Expr,
        calls: HashSet<usize>,
    ) -> usize {
        let id = self.helpers.reserve();
        self.helpers.finish(
            id,
            comprehensions::Helper {
                module: self.module,
                function: ir::Function {
                    params: (0..locals.len()).collect(),
                    returns,
                    locals,
                    body: vec![Statement::Return(result)],
                },
                calls,
                binding_reads: HashSet::new(),
                source_frame: false,
            },
        );
        id
    }

    /// Keep a plain source singleton when erasing a nullary function
    /// with a concrete result. Only its invocation view needs to box
    /// that result. An unknown callable or an owned receiver has no
    /// source entry here and cannot be adapted by guessing a target.
    pub(super) fn boxed_result_adapter(&self, value: &Expr) -> Option<usize> {
        let ExprKind::Builtin(Builtin::StaticFunction(function), _) = value.kind else {
            return None;
        };
        let (params, result) = self.types.signature(value.ty)?;
        if !params.is_empty()
            || !self.object_value_supported(result)
            || self.types.function_site(function).is_none()
            || self.types.cache_adapter(function).is_some()
            || self.types.constructor_base(value.ty).is_some()
            || self.types.dispatcher(value.ty).is_some()
        {
            return None;
        }
        let called = Expr {
            ty: result,
            kind: ExprKind::Call(function, ir::CallArgs::positional(Vec::new())),
        };
        Some(self.returning_adapter(
            Vec::new(),
            Type::ObjectValue,
            called.into_object_value(),
            HashSet::from([function]),
        ))
    }

    /// A saved __next__ pulls the original cursor, including after a separate
    /// next(cursor) call. Keep it rooted in the same capture ABI as readline.
    pub(super) fn bound_cursor_next(&self, cursor: Expr, element: Type) -> Expr {
        let context = self.types.tuple(vec![cursor.ty]);
        let receiver = Expr {
            ty: cursor.ty,
            kind: ExprKind::Field(Box::new(Expr::local(0, context)), 0),
        };
        let mut locals = vec![context];
        let pull = pipelines::Prepared::pull_cursor(
            receiver,
            element,
            ir::IterNextKind::Generic,
            |ty, _| {
                locals.push(ty);
                locals.len() - 1
            },
        );
        let mut body = pull.evaluate;
        body.extend(pull.acquire);
        body.extend(pull.next);
        body.push(Statement::If(
            Expr::local(pull.ready, Type::Bool),
            vec![Statement::Return(Expr::local(pull.value, element))],
            vec![Statement::raise(Expr {
                ty: Type::Exception,
                kind: ExprKind::Exception {
                    kind: exception_kind("StopIteration").unwrap(),
                    message: None,
                },
            })],
        ));
        let function = self.helpers.reserve();
        self.helpers.finish(
            function,
            comprehensions::Helper {
                module: self.module,
                function: ir::Function {
                    params: vec![0],
                    returns: element,
                    locals,
                    body,
                },
                calls: HashSet::new(),
                binding_reads: HashSet::new(),
                source_frame: false,
            },
        );
        Expr {
            ty: self.types.callable(vec![], element),
            kind: ExprKind::Callable {
                function,
                receiver: Some(Box::new(Expr {
                    ty: context,
                    kind: ExprKind::Tuple(vec![cursor]),
                })),
            },
        }
    }

    /// The callable owns a record whose field retains the original stream.
    /// Read the current position on each invocation, including after a seek.
    pub(super) fn readline_value(
        &self,
        stream: Expr,
        site: ast::ExprAttribute<'_>,
    ) -> Result<Expr, String> {
        let ty = stream.ty;
        let result = match ty {
            Type::StringIO | Type::TextWrapper | Type::TextIO => Type::Str,
            Type::BinaryIO | Type::BytesIO => Type::Bytes,
            _ => unreachable!("readline requires a stream"),
        };
        let context = self.types.tuple(vec![ty]);
        let receiver = Expr {
            ty,
            kind: ExprKind::Field(Box::new(Expr::local(0, context)), 0),
        };
        let kind = if ty == Type::StringIO {
            let size = self.coerce(Expr::none(), self.types.optional(Type::Int), &site)?;
            ExprKind::Builtin(
                Builtin::StringIo(ir::StringIoOperation::Read),
                vec![receiver, size, Expr::boolean(true)],
            )
        } else {
            ExprKind::Builtin(Builtin::FileReadline, vec![receiver])
        };
        let line = Expr { ty: result, kind };
        Ok(self.bind_stream_method(stream, context, line, vec![], result == Type::Bytes))
    }

    /// Store the stream in a record. The ordinary bound-method ABI
    /// requires a rooted record even when a file itself is an Object.
    fn bind_stream_method(
        &self,
        stream: Expr,
        context: Type,
        body: Expr,
        parameters: Vec<Type>,
        binary_reader: bool,
    ) -> Expr {
        let result = body.ty;
        let mut locals = vec![context];
        locals.extend_from_slice(&parameters);
        let function = self.returning_adapter(locals, result, body, HashSet::new());
        if binary_reader {
            self.types.mark_binary_reader(function);
        }
        Expr {
            ty: self.types.callable(parameters, result),
            kind: ExprKind::Callable {
                function,
                receiver: Some(Box::new(Expr {
                    ty: context,
                    kind: ExprKind::Tuple(vec![stream]),
                })),
            },
        }
    }

    pub(super) fn binary_read_once_value(&self, stream: Expr) -> Expr {
        let context = self.types.tuple(vec![stream.ty]);
        let receiver = Expr {
            ty: stream.ty,
            kind: ExprKind::Field(Box::new(Expr::local(0, context)), 0),
        };
        let body = Expr {
            ty: Type::Bytes,
            kind: ExprKind::Builtin(
                Builtin::BinaryReadOnce,
                vec![receiver, Expr::local(1, Type::Int)],
            ),
        };
        self.bind_stream_method(stream, context, body, vec![Type::Int], false)
    }

    /// A bound capability query reads the live stream at invocation.
    pub(super) fn stream_query_value(&self, stream: Expr, query: ir::FileQuery) -> Expr {
        let context = self.types.tuple(vec![stream.ty]);
        let receiver = Expr {
            ty: stream.ty,
            kind: ExprKind::Field(Box::new(Expr::local(0, context)), 0),
        };
        let body = Expr {
            ty: Type::Bool,
            kind: ExprKind::Builtin(Builtin::FileQuery(query), vec![receiver]),
        };
        self.bind_stream_method(stream, context, body, vec![], false)
    }

    /// Expose str.join or a bound string's join as an exact native callback.
    pub(super) fn string_join_value(&mut self, receiver: Option<Expr>) -> Expr {
        let list = self.types.list(Type::Str);
        let context = receiver.map(|value| Expr {
            ty: self.types.tuple(vec![Type::Str]),
            kind: ExprKind::Tuple(vec![value]),
        });
        let first = context.as_ref().map_or(Type::Str, |c| c.ty);
        let separator = if context.is_some() {
            Expr {
                ty: Type::Str,
                kind: ExprKind::Field(Box::new(Expr::local(0, first)), 0),
            }
        } else {
            Expr::local(0, Type::Str)
        };
        let result = Expr {
            ty: Type::Str,
            kind: ExprKind::Builtin(Builtin::StringJoin, vec![separator, Expr::local(1, list)]),
        };
        let id = self.returning_adapter(vec![first, list], Type::Str, result, HashSet::new());
        Expr {
            ty: self.types.callable(
                if context.is_some() {
                    vec![list]
                } else {
                    vec![Type::Str, list]
                },
                Type::Str,
            ),
            kind: ExprKind::Callable {
                function: id,
                receiver: context.map(Box::new),
            },
        }
    }

    /// Converts a fixed definition or bound method into its exact positional ABI.
    pub(super) fn callable_value(
        &mut self,
        signature: &Signature,
        receiver: Option<Expr>,
        expected: Option<Type>,
        node: &impl Ranged,
    ) -> Result<Expr, String> {
        if self.classes.contexts.contains_key(&signature.id) {
            return Err(error(
                self.source,
                node,
                "context manager factories require a direct call",
            ));
        }
        let skip = usize::from(receiver.is_some());
        if let Some(&item) = self.classes.producer_items.get(&signature.id) {
            let native_generators::Item::Known(item) = item else {
                return Err(error(
                    self.source,
                    node,
                    "a generator callback needs a settled item type",
                ));
            };
            if signature.asynchronous
                || signature.params.iter().any(|p| {
                    !p.kind.accepts_positional()
                        || p.default.is_some()
                        || p.ty == Type::Unrepresented
                })
                || receiver
                    .as_ref()
                    .is_some_and(|r| signature.params.first().is_none_or(|p| p.ty != r.ty))
            {
                return Err(error(
                    self.source,
                    node,
                    "generator callbacks need fixed positional inputs",
                ));
            }
            let ty = self.types.callable(
                signature.params[skip..].iter().map(|p| p.ty).collect(),
                self.types.cursor(item),
            );
            let factories = &self.helpers.generator_factories;
            let cached = factories.borrow().get(&signature.id).copied();
            let function = cached.unwrap_or_else(|| {
                let entry = self.helpers.reserve();
                let locals = signature.params.iter().map(|p| p.ty).collect();
                self.helpers
                    .finish(entry, self.generator_factory(signature.id, locals, item));
                if self.inference.is_none() {
                    self.types.bind_callable_entry(signature.id, entry, false);
                }
                factories.borrow_mut().insert(signature.id, entry);
                entry
            });
            self.calls.insert(function);
            let value = Expr {
                ty,
                kind: ExprKind::Callable {
                    function,
                    receiver: receiver.map(Box::new),
                },
            };
            let value = if skip == 0 {
                Expr {
                    ty,
                    kind: ExprKind::Builtin(Builtin::StaticFunction(function), vec![value]),
                }
            } else {
                value
            };
            return if let Some(expected) = expected {
                self.coerce(value, expected, node)
            } else {
                Ok(value)
            };
        }
        if signature.asynchronous {
            self.types
                .set_coroutine_target(signature.id, crate::types::CoroutineTarget::Coroutine);
        }
        let shortened = expected
            .and_then(|ty| self.types.signature(ty))
            .filter(|(params, _)| {
                skip == 0
                    && signature.callable_defaults(params.len())
                    && !self.classes.cached.contains_key(&signature.id)
            });
        let erase_source = expected == Some(Type::FunctionValue)
            && receiver.is_none()
            && signature.method.is_none()
            && !signature.asynchronous
            && signature.keyword_entry.is_none()
            && !self.classes.cached.contains_key(&signature.id);
        if shortened.is_none()
            && !erase_source
            && signature.params[skip..].iter().any(|parameter| {
                matches!(
                    parameter.kind,
                    ParameterKind::KeywordOnly
                        | ParameterKind::Variadic
                        | ParameterKind::KeywordRest
                )
            })
        {
            if expected.is_none() && receiver.is_none() {
                return Err(self.classified_error(
                    Kind::UnsupportedRepresentation,
                    node,
                    "this callable needs a fixed signature. Annotate its parameters and return type or call it directly",
                ));
            }
            return Err(error(
                self.source,
                node,
                "function values require fixed positional parameters",
            ));
        }
        let class_method = signature.method.is_some_and(|method| {
            method.kind(self.classes.declarations) == crate::classes::MethodKind::Class
        });
        let method_site = signature
            .method
            .filter(|_| class_method || (receiver.is_some() && !signature.asynchronous));
        // A saved method with defaults can infer missing formals at its later source-bound call.
        let signature = if let Some(inference) = self.inference
            && (expected.is_some()
                || method_site.is_none()
                || class_method
                || !signature.has_defaults_after_receiver())
        {
            let asynchronous = signature.asynchronous;
            inference.callable_signature(
                signature,
                skip,
                expected
                    .and_then(|ty| self.types.signature(ty))
                    .map(|(params, result)| {
                        let returns = if asynchronous {
                            self.types.awaited(result).unwrap_or(result)
                        } else {
                            result
                        };
                        (params, returns)
                    }),
                self,
                node,
            )?
        } else {
            Cow::Borrowed(signature)
        };
        let ty = signature.callable_type(self, skip);
        let unbound = receiver.is_none();
        let ty = if let Some(method) = method_site {
            // Inherited reads share a source binder even when they select different
            // native bodies. Keep specialized layouts and nonliteral defaults local.
            let class = &self.classes.declarations.definitions[method.class];
            let owner = self.classes.declarations.ids[&class.method_origins[method.index]];
            let method = if class_method
                && owner != method.class
                && let Some(original) =
                    self.classes.methods[owner].get(class.methods[method.index].name.as_str())
                && original.returns == signature.returns
                && original
                    .params
                    .iter()
                    .map(|p| p.ty)
                    .eq(signature.params.iter().map(|p| p.ty))
                && class.methods[method.index]
                    .node()
                    .parameters()
                    .iter_non_variadic()
                    .all(|p| p.default().is_none_or(ast::Expr::is_literal_expr))
            {
                original.method.unwrap()
            } else {
                method
            };
            self.types.source_method(
                ty,
                method.class,
                method.index,
                receiver.as_ref().map(|r| r.ty),
            )
        } else if unbound && let Some(&policy) = self.classes.cached.get(&signature.id) {
            self.types.declared_cache(ty, signature.id, policy)
        } else {
            ty
        };
        // The inherited spelling retains its checked receiver type. Its source
        // function accepts that instance through the declaring class's native ABI.
        let declaration = if unbound
            && !signature.asynchronous
            && let Some(method) = signature.method
            && method.kind(self.classes.declarations) == crate::classes::MethodKind::Instance
            && !self.classes.cached.contains_key(&signature.id)
        {
            let class = &self.classes.declarations.definitions[method.class];
            let owner = self.classes.declarations.ids[&class.method_origins[method.index]];
            self.classes.methods[owner]
                .get(class.methods[method.index].name.as_str())
                .filter(|original| {
                    owner != method.class
                        && !original.asynchronous
                        && !self.classes.producer_items.contains_key(&original.id)
                        && !self.classes.cached.contains_key(&original.id)
                        && original.returns == signature.returns
                        && original
                            .params
                            .first()
                            .zip(signature.params.first())
                            .is_some_and(|(formal, receiver)| {
                                formal.ty == Type::Class(owner)
                                    && receiver.ty == Type::Class(method.class)
                                    && self.record_upcast(receiver.ty, formal.ty)
                            })
                        && original.params.iter().skip(1).map(|p| p.ty).eq(signature
                            .params
                            .iter()
                            .skip(1)
                            .map(|p| p.ty))
                })
        } else {
            None
        };
        let (function, entry_ty) = if let Some(original) = declaration {
            let receiver = signature.params[0].ty;
            let formal = original.params[0].ty;
            if self
                .types
                .may_own_file(receiver, &self.classes.fields, true)
                != self.types.may_own_file(formal, &self.classes.fields, true)
            {
                return Err(self.unsupported_builtin(
                    "an inherited callable with different receiver ownership",
                    node,
                ));
            }
            (original.id, original.callable_type(self, 0))
        } else {
            (signature.id, ty)
        };
        let value = Expr {
            ty: entry_ty,
            kind: ExprKind::Callable {
                function,
                receiver: receiver.map(Box::new),
            },
        };
        if unbound {
            let value = if entry_ty == ty {
                value
            } else {
                Expr {
                    ty,
                    kind: ExprKind::Builtin(Builtin::RecordView, vec![value]),
                }
            };
            let original = Expr {
                ty,
                kind: ExprKind::Builtin(Builtin::StaticFunction(function), vec![value]),
            };
            if let Some((inputs, returns)) = shortened {
                let used = inputs.len();
                if !signature.callable_defaults(used)
                    || !signature.params[..used]
                        .iter()
                        .map(|p| p.ty)
                        .eq(inputs.iter().copied())
                    || self.published_return(&signature) != returns
                {
                    return Err(error(
                        self.source,
                        node,
                        "function defaults require a matching Callable prefix and result",
                    ));
                }
                let mut args: Vec<_> = inputs
                    .iter()
                    .enumerate()
                    .map(|(slot, &ty)| Expr::local(slot, ty))
                    .collect();
                for (index, param) in signature.params.iter().enumerate().skip(used) {
                    let default = param.default.as_ref().unwrap();
                    self.record_default_read(default, Some((function, 0)), index);
                    args.push(default.clone());
                }
                let ty = self.types.callable(inputs.clone(), returns);
                let call = Expr {
                    ty: returns,
                    kind: ExprKind::Call(function, ir::CallArgs::positional(args)),
                };
                let adapter =
                    self.returning_adapter(inputs, returns, call, HashSet::from([function]));
                // Keep the original singleton. The shortened signature
                // changes the entry used at invocation, never its identity.
                return Ok(Expr {
                    ty,
                    kind: ExprKind::Builtin(Builtin::DefaultCallable(adapter), vec![original]),
                });
            }
            Ok(original)
        } else if let Some(expected) = expected {
            self.coerce(value, expected, node)
        } else {
            Ok(value)
        }
    }

    /// An escaping callable has no environment to store enclosing locals.
    pub(super) fn lambda_value(
        &mut self,
        lambda: ast::ExprLambda<'_>,
        parameters: Option<Vec<Type>>,
        returns: Option<Type>,
    ) -> Result<Expr, String> {
        self.lower_lambda(lambda, parameters, returns, None)
    }

    /// An immediate iterator invokes its lambda in a fresh lexical frame on every
    /// pull. Its private arguments read enclosing slots at that point, so later
    /// rebinding is visible without creating an escaping closure.
    pub(super) fn pull_lambda(&mut self, lambda: ast::ExprLambda<'_>) -> Result<Expr, String> {
        self.immediate_lambda(lambda, Vec::new())
    }

    pub(super) fn immediate_lambda(
        &mut self,
        lambda: ast::ExprLambda<'_>,
        args: Vec<Expr>,
    ) -> Result<Expr, String> {
        let parameters = args.iter().map(|arg| arg.ty).collect();
        self.lower_lambda(lambda, Some(parameters), None, Some(args))
    }

    fn lower_lambda(
        &mut self,
        lambda: ast::ExprLambda<'_>,
        parameters: Option<Vec<Type>>,
        returns: Option<Type>,
        immediate: Option<Vec<Expr>>,
    ) -> Result<Expr, String> {
        let pull = immediate.is_some();
        if matches!(lambda.body().classify(), ast::ExprKind::Yield(_)) {
            return Err(self.unsupported_builtin("generator lambda", &lambda));
        }
        let layout = Kind::UnsupportedRepresentation;
        let declared = lambda.parameters();
        let object_signature = declared.is_some_and(|parameters| {
            parameters.first_vararg().is_some()
                || parameters.last_kwarg().is_some()
                || !parameters.iter_keyword_only().next().is_none()
                || parameters
                    .iter_non_variadic()
                    .any(|parameter| parameter.default().is_some())
        });
        let mut unavailable = object_signature.then(|| {
            self.classified_error(
                layout,
                &lambda,
                "lambda parameters must be positional and required. Use a named function for defaults",
            )
        });
        let names = declared
            .into_iter()
            .flat_map(|parameters| parameters.iter_non_variadic())
            .collect::<Vec<_>>();
        let parameters = if object_signature {
            for parameter in &names {
                if let Some(default) = &parameter.default() {
                    self.expr(*default)?;
                }
            }
            vec![Type::Unrepresented; names.len()]
        } else if let Some(parameters) = parameters {
            parameters
        } else {
            if !names.is_empty() {
                unavailable = Some(self.classified_error(
                    Kind::UnsupportedRepresentation,
                    &lambda,
                    "lambda parameters need concrete types. Use an annotated function",
                ));
            }
            vec![Type::Unrepresented; names.len()]
        };
        if parameters.len() != names.len() {
            return Err(error(
                self.source,
                &lambda,
                "lambda parameter count does not match its Callable context",
            ));
        }
        let (reads, mut bound) = function_scope::expression_bindings(lambda.body());
        bound.extend(names.iter().map(|parameter| parameter.name().to_string()));
        let variadics = declared
            .into_iter()
            .flat_map(|params| {
                params
                    .first_vararg()
                    .map(|param| (param, self.types.var_tuple(Type::Unrepresented)))
                    .into_iter()
                    .chain(
                        params
                            .last_kwarg()
                            .map(|param| (param, self.types.dict(Type::Str, Type::Unrepresented))),
                    )
            })
            .collect::<Vec<_>>();
        bound.extend(variadics.iter().map(|(param, _)| param.name().to_string()));
        let mut captures = reads
            .into_iter()
            .filter(|name| !bound.contains(name))
            .filter_map(|name| self.names.get(&name).map(|&slot| (slot, name)))
            .collect::<Vec<_>>();
        if !pull && !captures.is_empty() {
            unavailable.get_or_insert_with(|| {
                self.classified_error(
                    layout,
                    &lambda,
                    "this lambda captures a changing value. Pass it explicitly to a named function",
                )
            });
        }
        let id = self.helpers.reserve();
        let omitted_free = self.unbound_assert_captures();
        let mut helper = Checker::new(
            self.graph,
            self.module,
            self.functions,
            self.classes,
            self.types,
            self.helpers,
            self.globals,
        );
        // Keep the binder's layout failure while checking the lambda body for
        // independent source errors, just as for any other checked region.
        *helper.unrepresented.get_mut() = unavailable;
        helper.frame = LexicalFrame::Named(ast::name::Name::new_static("<lambda>"));
        helper.omitted_assert_free = omitted_free;
        helper.inference = self.inference;
        helper.class = self.class;
        helper.class_receiver = self
            .class_receiver
            .clone()
            .filter(|name| !bound.contains(name));
        let mut params = Vec::new();
        for (parameter, &ty) in names.iter().zip(&parameters) {
            let slot = helper.bind_parameter(*parameter, ty, None, None)?;
            params.push(slot);
        }
        for (parameter, ty) in variadics {
            params.push(helper.bind_parameter(parameter, ty, None, None)?);
        }
        let mut args = immediate.unwrap_or_default();
        captures.sort_unstable_by_key(|(slot, _)| *slot);
        for (source, name) in captures {
            if !self.assigned.contains(&source) {
                return Err(error(
                    self.source,
                    &lambda,
                    "captured local may be uninitialized",
                ));
            }
            // A later pull may see a different optional or union arm.
            let value = self.local(source);
            let slot = helper.declare_binding(&name, value.ty, &lambda, true, None)?;
            helper.assigned.insert(slot);
            // An escaping lambda reads the later cell value. Only its lexical annotation survives.
            let origin = if pull {
                self.assigned.value_source(source)
            } else {
                self.declared_slots
                    .get(&source)
                    .copied()
                    .map(ValueSource::Declaration)
            };
            helper.assigned.set_value_source(slot, origin);
            params.push(slot);
            args.push(value);
        }
        let result = if let Some(returns) = returns {
            helper.expr_expected(lambda.body(), returns)
        } else {
            helper.expr(lambda.body())
        };
        let body = helper.finish_region(result)?;
        let returns = body.ty;
        let body = vec![Statement::Return(body)];
        self.outlined.insert(lambda.range());
        if self.inference.is_none() {
            helper.source_reads().visit_expr(lambda.body());
        }
        self.helpers.finish(
            id,
            comprehensions::Helper {
                module: self.module,
                function: ir::Function {
                    params,
                    returns,
                    locals: helper.locals,
                    body,
                },
                calls: helper.calls,
                binding_reads: helper.binding_reads.into_inner(),
                source_frame: true,
            },
        );
        if pull {
            self.calls.insert(id);
            return Ok(Expr {
                ty: returns,
                kind: ExprKind::Call(id, ir::CallArgs::positional(args)),
            });
        }
        Ok(Expr {
            ty: self.types.callable(parameters, returns),
            kind: ExprKind::Callable {
                function: id,
                receiver: None,
            },
        })
    }

    pub(super) fn fixed_len(&self, value: &Expr) -> Option<FixedLen> {
        if self.graph.mutable_builtin_len {
            return None;
        }
        if matches!(value.kind, ExprKind::Builtin(Builtin::BuiltinsLen, _)) {
            return Some(FixedLen::Builtin);
        }
        (self.globals.value_origin(value) == Some(ValueSource::BuiltinLen))
            .then_some(FixedLen::Global)
    }

    /// Callable types contain positional types, not parameter names or defaults.
    pub(super) fn invoke(
        &mut self,
        call: ast::ExprCall<'_>,
        callable: Expr,
    ) -> Result<Expr, String> {
        if let Some(binding) = self.fixed_len(&callable) {
            let result = self.named_builtin_call(call, "len")?;
            return Ok(match binding {
                FixedLen::Builtin => result,
                FixedLen::Global => partials::after(callable, result),
            });
        }
        if callable.ty == Type::Unrepresented {
            return Err(self.unsupported_call(call));
        }
        if callable.ty == Type::FunctionValue {
            return Err(error(
                self.source,
                &call,
                "an indirect call through Callable[..., Any] needs an exact signature",
            ));
        }
        if let Type::WeakProxy(class) = callable.ty {
            return self.weak_proxy_call(call, callable, class);
        }
        if let Type::Class(class) = callable.ty
            && self.classes.declares_call(class)
        {
            self.require_call_slots(class, &call)?;
            return self.dispatch_record(class, callable, &call, |checker, layout, receiver| {
                let signature = checker.classes.methods[layout]
                    .get("__call__")
                    .ok_or_else(|| error(checker.source, &call, "record is not callable"))?
                    .clone();
                checker.source_call(call, &signature, Some(receiver), 1)
            });
        }
        if let Type::Placeholder(kind) = callable.ty {
            return self.placeholder_call(call, callable, kind);
        }
        if let Type::CmpKey(frame, _) = callable.ty {
            return self.bind_cmp_key(call, callable, frame);
        }
        let callable = if callable.ty == Type::FunctionRef
            && call.arguments().args().is_empty()
            && call.arguments().keywords().is_empty()
        {
            typing::typed_function(callable, self.types.callable(vec![], Type::None))
        } else {
            callable
        };
        if callable.ty == Type::OverloadStub {
            if call
                .arguments()
                .args()
                .iter()
                .any(ast::Expr::is_starred_expr)
                || call
                    .arguments()
                    .keywords()
                    .iter()
                    .any(|kw| kw.arg().is_none())
            {
                return Err(error(
                    self.source,
                    &call,
                    "expanded arguments to an overload dummy require runtime argument validation",
                ));
            }
            let mut args = call
                .arguments()
                .args()
                .iter()
                .chain(call.arguments().keywords().iter().map(|k| k.value()))
                .collect::<Vec<_>>();
            args.sort_by_key(|e| e.range().start());
            let mut body = vec![Statement::Expr(callable)];
            for arg in args {
                body.push(Statement::Expr(self.expr(arg)?));
            }
            // A real overload dummy accepts arbitrary arguments. Keep checks inside each operand.
            self.graph.checked_overload(self.module, call.range());
            self.graph
                .checked_missing_argument(self.module, call.range());
            self.graph.checked_keywords(
                self.module,
                call.arguments().keywords().iter().map(|node| node.range()),
            );
            for arg in call.arguments().args() {
                self.graph.checked_excess_argument(self.module, arg.range());
            }
            return Ok(Expr {
                ty: Type::None,
                kind: ExprKind::Scope {
                    body,
                    clear: vec![],
                    value: Box::new(Expr {
                        ty: Type::None,
                        kind: ExprKind::Builtin(
                            Builtin::Typing(ir::TypingOperation::CallStub),
                            vec![],
                        ),
                    }),
                },
            });
        }
        if let Type::StrDescriptor(method) = callable.ty {
            return self.invoke_descriptor(call, callable, method);
        }
        if let Type::Class(class) = callable.ty
            && self.bundled_mock_class(class, "_PatchFactory")
        {
            return Err(self.unsupported_builtin("unittest.mock.patch", &call));
        }
        if let Type::Class(class) = callable.ty
            && self.native_mock(class)
        {
            return self.record_mock_call(call, class, callable);
        }
        if let Some(result) = self.invoke_bound_unittest(call, &callable)? {
            return Ok(result);
        }
        if let Some(base) = self.types.constructor_base(callable.ty) {
            let signature = self.classes.methods[base].get("__init__").ok_or_else(|| {
                error(
                    self.source,
                    &call,
                    "class factory requires a known initializer",
                )
            })?;
            // The adapter takes all arguments in formal order, including
            // the keyword-rest dictionary. Resolve the callee before operands.
            let mut scope = calls::ArgumentScope::default();
            let target = scope.hold(self, callable);
            let signature = signature.clone();
            let args = self
                .bind_eager_arguments(
                    call,
                    calls::CallParameters::Constructor(
                        &signature,
                        base,
                        &self.class_object_view(target.clone()),
                    ),
                    None,
                    Some(&mut scope),
                    None,
                    &mut |checker, index, supplied| {
                        let p = &signature.params[index + 1];
                        supplied.checked(
                            checker,
                            p.ty,
                            p.sign_only,
                            signature.parameter_declaration(index + 1),
                        )
                    },
                )?
                .continue_value()
                .expect("the saved constructor owns its receiver");
            return Ok(scope.finish(Expr {
                ty: Type::Class(base),
                kind: ExprKind::Invoke {
                    callable: Box::new(target),
                    args,
                },
            }));
        }
        if let Some((signature, receiver)) = self.saved_method(callable.ty) {
            // A required positional instance call already has its receiver-bound ABI.
            let bind_declaration = receiver.is_none_or(|ty| ty == Type::BuiltinClass)
                || !call.arguments().keywords().is_empty()
                || signature.has_defaults_after_receiver();
            if !signature.asynchronous && bind_declaration {
                let signature = signature.clone();
                let (returns, args) = self.bind_source(
                    call,
                    &signature,
                    None,
                    usize::from(receiver.is_some()),
                    None,
                )?;
                return Ok(Expr {
                    ty: returns,
                    kind: ExprKind::Invoke {
                        callable: Box::new(callable),
                        args,
                    },
                });
            }
        }
        let optional = self
            .types
            .payload(callable.ty)
            .filter(|&ty| self.types.is_synchronous_callback(ty));
        let (params, returns) = self
            .types
            .signature(optional.unwrap_or(callable.ty))
            .ok_or_else(|| {
                error(
                    self.source,
                    &call,
                    "an indirect call requires an exact Callable signature",
                )
            })?;
        let value = self.positional_invoke(call, callable, params, returns, optional)?;
        // This includes a checked argument that terminates before invocation.
        if optional.is_some() {
            self.graph.checked_noncallable(self.module, call.range());
        }
        Ok(value)
    }

    fn positional_invoke(
        &mut self,
        call: ast::ExprCall<'_>,
        callable: Expr,
        params: Vec<Type>,
        returns: Type,
        optional: Option<Type>,
    ) -> Result<Expr, String> {
        let needs_cell_default = call.arguments().args().len() < params.len()
            && matches!(callable.kind, ExprKind::Local(slot)
                if self.assigned.value_source(slot) == Some(ValueSource::ReboundMethod));
        if !call.arguments().keywords().is_empty()
            || (call.arguments().args().len() != params.len() && !needs_cell_default)
        {
            return Err(error(
                self.source,
                &call,
                "indirect calls require the full positional Callable signature; keywords and omitted defaults are unsupported",
            ));
        }
        if let Some(ValueSource::CapturedArgument(error, _)) = self.value_source(&callable)
            && self.fixed_callback_call(call)
            && call
                .arguments()
                .args()
                .iter()
                .all(ast::Expr::is_literal_expr)
        {
            return Err((*error).clone());
        }
        let local = call
            .func()
            .as_name_expr()
            .and_then(|name| self.names.get(name.id()));
        let saved = match &callable.kind {
            ExprKind::Local(slot) => self.saved_call_target(*slot),
            _ => None,
        };
        // A stored function supplies layout evidence even when this invocation must
        // still load the callable. Keep the stronger saved-target proof for direct dispatch.
        let sequence_callee = self.inference.and_then(|inference| {
            if let Some(ValueSource::Function(id)) = self.value_source(&callable) {
                Some((inference, id))
            } else {
                None
            }
        });
        let local_callable = matches!(callable.kind, ExprKind::Local(slot)
            if local == Some(&slot) && self.locals[slot] == callable.ty && matches!(callable.ty, Type::Callable(_)));
        let declaration = local
            .and_then(|slot| self.declared_slots.get(slot))
            .copied()
            .or_else(|| self.value_declaration(&callable));
        let index_callable = self.types.index_callable_signature(callable.ty).is_some();
        let cold_frame = matches!(returns, Type::Coroutine(_));
        // Resolve the loaded callable before an argument can replace its slot.
        let eager = cold_frame
            && self.asynchronous
            && matches!(self.value_source(&callable), Some(ValueSource::CoroutineCallback(_, target))
                if self.types.coroutine_target(target).is_none());
        let mut values =
            Vec::with_capacity(call.arguments().args().len() + usize::from(cold_frame));
        let source = self.source;
        // An omitted expression may have a source contract of its own. The ordinary
        // binder checks the call whenever its unevaluated tail contains one.
        let last_source_operand = std::cell::LazyCell::new(|| {
            call.arguments().args().iter().rposition(|arg| {
                !arg.is_literal_expr() || calls::scalar_literal(arg, source).is_err()
            })
        });
        let origin = self.value_source(&callable);
        for (slot, (argument, ty)) in call.arguments().args().iter().zip(params).enumerate() {
            let checked_tail = || last_source_operand.is_none_or(|last| last <= slot);
            let value = if slot == 0 && index_callable {
                let value = self.expr(argument)?;
                if self.terminating_operand(&value) && checked_tail() {
                    value
                } else {
                    self.index_value(value, &argument)?
                }
            } else {
                let context = sequence_callee.map_or(ty, |(inference, id)| {
                    inference.sequence_context(id, slot, ty, argument)
                });
                // A stored source function still owns its declared mutable operands.
                let container_contract = if self.types.is_display_container(context) {
                    declaration.or_else(|| {
                        let Some(ValueSource::Function(id)) = origin else {
                            return None;
                        };
                        self.functions
                            .values()
                            .find(|s| s.id == id)?
                            .parameter_declaration(slot)
                    })
                } else {
                    None
                };
                calls::Supplied::Source(argument).check_with(
                    self,
                    context,
                    false,
                    container_contract,
                    |checker, value, expected, site| {
                        if checker.terminating_operand(&value) && checked_tail() {
                            return Ok(value);
                        }
                        if let Some((inference, id)) = sequence_callee
                            && let Some(member) =
                                inference.sequence_member(id, slot, value.ty, checker)
                        {
                            return inference.bind_sequence(id, slot, member, checker, value, site);
                        }
                        checker.coerce(value, expected, &site).map_err(|error| {
                            if !local_callable {
                                return error;
                            }
                            // The inferred signature supplies a layout for this copy. Only a
                            // saved target or a written declaration owns its argument contract.
                            if saved.is_none()
                                && container_contract.is_none()
                                && declaration.is_none()
                                && matches!(&error, Failure::Diagnostic(d) if d.kind == Kind::ExactType)
                                && matches!(checker.value_source(&callable), Some(ValueSource::Function(_)))
                            {
                                return checker.unsupported_builtin("a converted callable argument", &site);
                            }
                            let Some(parameter) = checker
                                .graph
                                .session
                                .original_callee_is_annotated_parameter(
                                    checker.module,
                                    call,
                                    site.range(),
                                    &checker.graph.modules[checker.module].parsed,
                                )
                            else {
                                return error;
                            };
                            let declaration = declaration.or_else(|| checker.forwarded_declaration(call, slot, expected));
                            // An unannotated formal can receive different callbacks.
                            // Without a witnessed invocation the fixed ABI is speculative.
                            if !parameter && declaration.is_none() && saved.is_none()
                                && matches!(&error, Failure::Diagnostic(d) if d.kind == Kind::ExactType)
                                && checker.graph.session.reads_parameter(checker.module, call.func())
                            {
                                return checker.unsupported_builtin("an inferred callback argument", &site);
                            }
                            error
                                .expected_from(declaration, site.range())
                                .at_callable_argument(site.range(), || parameter)
                        })
                    },
                )?
            };
            if self.terminating_operand(&value) && checked_tail() {
                if value.ty != ty {
                    self.graph
                        .checked_argument_type(self.module, argument.range());
                }
                values.insert(0, callable);
                return Ok(calls::ArgumentScope::stopped(self, values, value, returns));
            }
            values.push(value);
        }
        if needs_cell_default {
            // The checked positional ABI constrains supplied arguments. The current
            // function in the shared cell owns the defaults for the remaining slots.
            self.defer_layout_error(&call);
            return Ok(Expr {
                ty: returns,
                ..Expr::unrepresented()
            });
        }
        if eager {
            let failure =
                self.classified_error(Kind::UnsupportedRepresentation, &call, EAGER_CALLBACK_ABI);
            if self.missing_operation(&failure) {
                return Ok(Expr {
                    ty: returns,
                    ..Expr::unrepresented()
                });
            }
        }
        if cold_frame {
            return Ok(self.indirect_coroutine(callable, values, returns));
        }
        if let Some(signature) = optional {
            // A field can change through an alias after a None guard. Retain
            // the object actually loaded before evaluating any arguments.
            // Even a missing target raises only after all operands have run.
            let mut scope = calls::ArgumentScope::default();
            let target = scope.hold(self, callable);
            let values = values
                .into_iter()
                .map(|value| scope.hold(self, value))
                .collect();
            let missing = Expr {
                ty: Type::Bool,
                kind: ExprKind::Builtin(Builtin::IsNone, vec![target.clone()]),
            };
            let absent = calls::type_error(
                returns,
                Vec::new(),
                "'NoneType' object is not callable".into(),
            );
            let present = Expr {
                ty: returns,
                kind: ExprKind::Invoke {
                    callable: Box::new(Expr {
                        ty: signature,
                        kind: ExprKind::Unwrap(Box::new(target)),
                    }),
                    args: ir::CallArgs::positional(values),
                },
            };
            return Ok(scope.finish(Expr {
                ty: returns,
                kind: ExprKind::Conditional(Box::new(missing), Box::new(absent), Box::new(present)),
            }));
        }
        let mut args = ir::CallArgs::positional(values);
        if let Some(id) = saved {
            if self.module_scope {
                // This call can end the initializer just like a direct source call.
                self.calls.insert(id);
            }
            args.site = ir::CallSite::SavedFunction(self.call_origin(call), id);
        }
        let value = Expr {
            ty: returns,
            kind: ExprKind::Invoke {
                callable: Box::new(callable),
                args,
            },
        };

        Ok(value)
    }

    pub(super) fn saved_call_target(&self, slot: usize) -> Option<usize> {
        if self.in_entry_module()
            && let Some(ValueSource::Function(id)) = self.assigned.value_source(slot)
        {
            Some(id)
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn callable_search_visits_shared_shapes_once() {
        use super::{Type, Types, contains_callable};
        let types = Types::default();
        let shared = (0..128).fold(Type::Int, |ty, _| types.tuple(vec![ty, ty]));
        assert!(!contains_callable(shared, &types));
        let with_callback = types.tuple(vec![types.callable(vec![], Type::None), shared]);
        assert!(contains_callable(with_callback, &types));
    }

    #[test]
    fn a_trailing_declaration_preserves_a_raising_call_operand() {
        let project = tempfile::tempdir().unwrap();
        let main = project.path().join("raising_operand.py");
        let source = include_str!("../../../../tests/fixtures/callables/raising_operand.py");
        std::fs::write(
            &main,
            format!("{source}\n\ndef unrelated() -> int:\n    return 19\n"),
        )
        .unwrap();
        crate::check_file(&main, None).unwrap();
    }

    #[test]
    fn a_type_checking_only_raise_preserves_the_physical_argument_error() {
        let project = tempfile::tempdir().unwrap();
        let main = project.path().join("main.py");
        std::fs::write(
            &main,
            "from typing import TYPE_CHECKING\ndef stop() -> None:\n    if TYPE_CHECKING:\n        raise ValueError()\ndef take(x: int) -> int:\n    return x\ntake(stop())\ndef unrelated() -> int:\n    return 19\n",
        )
        .unwrap();
        let error = crate::check_file(&main, None).unwrap_err();
        assert!(
            error.contains("main.py:7:6: Imre: expected int, got None"),
            "{error}"
        );
    }

    #[test]
    fn stored_provider_callable_selects_its_own_unsolved_signature() {
        use crate::frontend::{lower_with_caller_cache, phase::Kind};
        use crate::modules::SourceGraph;
        use std::fs;

        let project = tempfile::tempdir().unwrap();
        let installed = tempfile::tempdir().unwrap();
        let provider = installed.path().join("support.py");
        fs::write(
            &provider,
            "def earlier(text): return text\ndef selected(exc): return exc\n",
        )
        .unwrap();
        let entry = project.path().join("app.py");
        fs::write(
            &entry,
            "import support\ntry:\n    raise KeyError('marker')\nexcept KeyError as error:\n    helper = support.selected\n    print(helper(error))\n",
        )
        .unwrap();
        let mut graph = SourceGraph::load(&entry, None, &[installed.path().to_path_buf()]).unwrap();
        let diagnostic = lower_with_caller_cache(&mut graph, None).err().unwrap();
        assert_eq!(diagnostic.kind, Kind::UnsupportedRepresentation);
        assert_eq!(
            diagnostic.to_string().lines().next().unwrap(),
            format!(
                "{}:2:1: Imre: this callable needs a fixed signature. Annotate its parameters and return type or call it directly",
                provider.canonicalize().unwrap().display()
            ),
        );
    }

    #[test]
    fn callable_parameter_owns_its_argument_in_a_checked_file() {
        let dir = tempfile::tempdir().unwrap();
        let main = dir.path().join("main.py");
        let declarations = "import ast\nfrom collections.abc import Callable\ndef take(x: str) -> str: return x\ndef apply(take: Callable[[int], int]) -> int:\n";
        std::fs::write(&main, format!("{declarations}    return take('x')\n")).unwrap();
        let error = crate::check_file(&main, None).unwrap_err();
        assert!(
            error.contains("main.py:5:17: Imre: expected int, got str"),
            "{error}"
        );

        std::fs::write(&main, format!("{declarations}    return take(1)\n")).unwrap();
        crate::check_file(&main, None).unwrap();
    }

    #[test]
    fn a_copied_callable_keeps_its_declared_argument() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("aliases.py");
        let source = concat!(
            "from collections.abc import Callable\n",
            "def apply(cb: Callable[[int], int]) -> int:\n",
            "    method = cb\n",
            "    if False:\n",
            "        return method('x')\n",
            "    return 42\n",
        );
        std::fs::write(&file, source).unwrap();
        let error = crate::check_file(&file, None).unwrap_err();
        assert!(
            error.contains("aliases.py:5:23: Imre: expected int, got str"),
            "{error}"
        );
        std::fs::write(&file, source.replace("'x'", "7")).unwrap();
        crate::check_file(&file, None).unwrap();
    }

    #[test]
    fn a_reassigned_callable_keeps_its_declared_argument() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("callbacks.py");
        let source = "from collections.abc import Awaitable, Callable\nasync def cold(x: int) -> int:\n    return x\nasync def run(replacement: Callable[[int], Awaitable[int]]) -> int:\n    cb: Callable[[int], Awaitable[int]] = cold\n    cb = replacement\n    return await cb('wrong')\n";
        std::fs::write(&path, source).unwrap();
        let failure = crate::check_file(&path, None).unwrap_err();
        assert!(
            failure.contains("callbacks.py:7:21: Imre: expected int, got str"),
            "{failure}"
        );
        std::fs::write(&path, source.replace("'wrong'", "7")).unwrap();
        crate::check_file(&path, None).unwrap();
    }
}
