//! Eager typed library operations reuse the existing iterator and callback IR.

use super::*;
use crate::ir::SortKeys;

/// A private comprehension over range(len(...)) appending an invariant
/// string can use checked sequence repetition. Keep the length expression
/// first and require a bound local: even a zero-length repeat reads it.
fn repeated_join(parts: &Expr) -> Option<Expr> {
    let ExprKind::Scope { body, value, clear } = &parts.kind else {
        return None;
    };
    let [
        Statement::Assign(result, list),
        Statement::Scope { body, .. },
    ] = body.as_slice()
    else {
        return None;
    };
    let [
        Statement::For {
            target,
            args,
            body,
            orelse,
            ..
        },
    ] = body.as_slice()
    else {
        return None;
    };
    let n = match args.as_slice() {
        [n] => n,
        [start, n] if start.tagged_integer_literal() == Some(0) => n,
        _ => return None,
    };
    // Arbitrary range bounds need not fit Py_ssize_t, even for an empty
    // range. Native sequence lengths are nonnegative and always fit.
    if let ExprKind::Builtin(Builtin::Len, input) = &n.kind
        && matches!(input.as_slice(), [arg] if matches!(arg.ty, Type::Str | Type::Bytes | Type::List(_) | Type::ListInt))
        && matches!(&list.kind, ExprKind::List(items) if items.is_empty())
        && matches!(value.kind, ExprKind::Local(i) if i == *result)
        && clear.contains(result)
        && clear.contains(target)
        && orelse.is_empty()
        && let [Statement::Expr(append)] = body.as_slice()
        && let ExprKind::Builtin(Builtin::Append, items) = &append.kind
        && let [out, text] = items.as_slice()
        && matches!(out.kind, ExprKind::Local(i) if i == *result)
        && text.ty == Type::Str
        && matches!(text.kind, ExprKind::Local(i) if !clear.contains(&i))
    {
        return Some(Expr {
            ty: Type::Str,
            kind: ExprKind::Binary(
                Binary::Multiply,
                Box::new(n.clone()),
                Box::new(text.clone()),
                None,
            ),
        });
    }
    None
}

enum SortCallback {
    Value {
        slot: usize,
        declaration: Option<TypeDeclaration>,
    },
    Immediate {
        item: usize,
        key: Expr,
    },
}

fn replace_arguments(
    call: ast::ExprCall<'_>,
) -> Option<(ast::Expr<'_>, ast::Expr<'_>, Option<ast::Expr<'_>>)> {
    match (&call.arguments().args(), &call.arguments().keywords()) {
        (items0, items1)
            if let Some([old, new]) = items0.as_array()
                && let Some([]) = items1.as_array() =>
        {
            Some((old, new, None))
        }
        (items0, items1)
            if let Some([old, new, count]) = items0.as_array()
                && let Some([]) = items1.as_array() =>
        {
            Some((old, new, Some(count)))
        }
        (items0, items1)
            if let Some([old, new]) = items0.as_array()
                && let Some([kw]) = items1.as_array()
                && kw.arg().as_deref() == Some("count") =>
        {
            Some((old, new, Some(kw.value())))
        }
        _ => None,
    }
}

/// The receiver fixes the method, and the completed operand has a builtin non-string class.
fn fixed_replace_operand(call: ast::ExprCall<'_>, operand: ast::Expr<'_>) -> bool {
    let Some(method) = call.func().as_attribute_expr() else {
        return false;
    };
    if method.attr().as_str() != "replace" || !method.value().is_string_literal_expr() {
        return false;
    }
    match operand.classify() {
        ast::ExprKind::List(_)
        | ast::ExprKind::Tuple(_)
        | ast::ExprKind::Set(_)
        | ast::ExprKind::Dict(_) => true,
        ast::ExprKind::UnaryOp(op) => {
            matches!(op.op(), ast::UnaryOp::UAdd | ast::UnaryOp::USub)
                && op.operand().is_number_literal_expr()
        }
        _ => operand.is_literal_expr() && !operand.is_string_literal_expr(),
    }
}

/// Select an existing ty overload diagnostic after the typed frontend stopped lowering.
pub(crate) fn literal_replace_mismatch(call: ast::ExprCall<'_>) -> bool {
    !call
        .arguments()
        .args()
        .iter()
        .any(ast::Expr::is_starred_expr)
        && replace_arguments(call).is_some_and(|(old, new, _)| {
            fixed_replace_operand(call, old) || fixed_replace_operand(call, new)
        })
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum JoinStyle {
    Plain,
    Shell,
    WindowsCommand,
}

#[derive(Clone, Copy)]
pub(super) enum ReverseSequence {
    List,
    Deque,
}

/// All leaves must be plain local reads so no later operand can change the
/// keys captured by an earlier union. Bound the number of membership probes.
fn local_key_union(expr: &Expr, dictionaries: &mut Vec<Expr>) -> bool {
    match &expr.kind {
        ExprKind::Builtin(Builtin::KeyUnion, sources) => sources
            .iter()
            .all(|source| local_key_union(source, dictionaries)),
        ExprKind::Local(_) if matches!(expr.ty, Type::Dict(_)) && dictionaries.len() < 4 => {
            dictionaries.push(expr.clone());
            true
        }
        _ => false,
    }
}

impl Checker<'_> {
    pub(super) fn math_fmod(&mut self, call: ast::ExprCall<'_>) -> Result<Expr, String> {
        calls::reject_unpacking(call, self.source)?;
        let args = &call.arguments();
        if !args.keywords().is_empty() || args.args().len() != 2 {
            let message = if args.keywords().is_empty() {
                format!("fmod expected 2 arguments, got {}", args.args().len())
            } else {
                "math.fmod() takes no keyword arguments".to_owned()
            };
            return self.positional_argument_error(
                call,
                &["x", "y"],
                Type::Float,
                unpacking::string(message),
            );
        }
        let mut values = Vec::with_capacity(2);
        for arg in args.args() {
            let value = powers::integer(self.expr(arg)?);
            if !matches!(value.ty, Type::Int | Type::Float) {
                return Err(error(
                    self.source,
                    &arg,
                    "math.fmod requires an integer or float",
                ));
            }
            values.push(value);
        }
        Ok(Expr {
            ty: Type::Float,
            kind: ExprKind::Builtin(Builtin::FloatFmod, values),
        })
    }

    /// Keep argument evaluation ahead of index conversion, including when k evaluates to None.
    pub(super) fn math_perm(&mut self, call: ast::ExprCall<'_>) -> Result<Expr, String> {
        let args = &call.arguments();
        if !self
            .graph
            .session
            .is_stdlib_function(self.module, call.func(), "math", "perm")
        {
            return Err(error(
                self.source,
                &call,
                "checked permutation requires a resolved math.perm call",
            ));
        }
        let message = if !args.keywords().is_empty() {
            Some("math.perm() takes no keyword arguments".into())
        } else {
            match args.args().len() {
                0 => Some("perm expected at least 1 argument, got 0".into()),
                1 | 2 => None,
                count => Some(format!("perm expected at most 2 arguments, got {count}")),
            }
        };
        self.graph.checked_overload(self.module, call.range());
        if let Some(message) = message {
            return self.positional_argument_error(
                call,
                &["n", "k"],
                Type::Int,
                unpacking::string(message),
            );
        }

        let mut scope = calls::ArgumentScope::default();
        let n_node = &args.args().at(0);
        let n = self.expr(*n_node)?;
        let n = scope.hold(self, n);
        let k = if let Some(node) = args.args().get(1) {
            let value = self.expr(node)?;
            Some((node, scope.hold(self, value)))
        } else {
            None
        };
        let n = self.index_word(n, *n_node, false)?;
        self.graph
            .checked_argument_type(self.module, n_node.range());
        let factorial = |n| Expr {
            ty: Type::Int,
            kind: ExprKind::Builtin(Builtin::MathFactorial, vec![n]),
        };
        let perm = |n, k| Expr {
            ty: Type::Int,
            kind: ExprKind::Builtin(Builtin::MathPerm, vec![n, k]),
        };
        let value = match k {
            None => factorial(n),
            Some((_, k)) if k.ty == Type::None => factorial(n),
            Some((node, k)) => {
                self.graph.checked_argument_type(self.module, node.range());
                if let Some(ty) = self.types.payload(k.ty) {
                    let n = scope.hold(self, n);
                    let absent = Expr {
                        ty: Type::Bool,
                        kind: ExprKind::Builtin(Builtin::IsNone, vec![k.clone()]),
                    };
                    let value = Expr {
                        ty,
                        kind: ExprKind::Unwrap(Box::new(k)),
                    };
                    let k = self.index_word(value, node, false)?;
                    Expr {
                        ty: Type::Int,
                        kind: ExprKind::Conditional(
                            Box::new(absent),
                            Box::new(factorial(n.clone())),
                            Box::new(perm(n, k)),
                        ),
                    }
                } else {
                    let k = self.index_word(k, node, false)?;
                    perm(n, k)
                }
            }
        };
        Ok(scope.finish(value))
    }

    /// Captures arguments before acquisition, materializes the source before key
    /// calls, and keeps the source argument rooted until the sorted result escapes.
    pub(super) fn sorted_call(
        &mut self,
        call: ast::ExprCall<'_>,
        element: Option<Type>,
    ) -> Result<Expr, String> {
        if call.arguments().args().len() != 1 {
            return Err(error(
                self.source,
                &call,
                "sorted requires one positional iterable",
            ));
        }
        if !self.graph.plain_native
            && let Some(sorted) = self.string_list_sorted_suffix(call, element)?
        {
            return Ok(sorted);
        }
        let mut body = Vec::new();
        let mut clear = Vec::new();
        let key = Self::sort_key(call);
        // Without a key, infer the sortable element independently of the
        // storage requested for the newly allocated result. Real keys retain
        // the destination context used to check their parameter.
        let input_hint = match (element, key) {
            (Some(Type::ObjectValue), Ok(k)) if k.is_none_or(|e| e.is_none_literal_expr()) => None,
            _ => element,
        };
        let input = self.expansion_input(call.arguments().args().at(0), input_hint)?;
        if !self.graph.plain_native
            && call.arguments().keywords().is_empty()
            && element.is_none_or(|ty| ty == Type::Int)
            && let Iteration::Container {
                iterable,
                items: false,
            } = &input
            && self.types.readable_set_element(iterable.ty) == Some(Type::Int)
        {
            return Ok(Expr {
                ty: Type::ListInt,
                kind: ExprKind::Builtin(Builtin::SortedIntSet, vec![iterable.clone()]),
            });
        }
        if call.arguments().keywords().is_empty()
            && element.is_none_or(|ty| ty == Type::Str)
            && let Iteration::Container {
                iterable,
                items: false,
            } = &input
            && self.types.set_element(iterable.ty) == Some(Type::Str)
        {
            let mut dictionaries = Vec::new();
            if local_key_union(iterable, &mut dictionaries) && dictionaries.len() >= 2 {
                return Ok(Expr {
                    ty: self.types.list(Type::Str),
                    kind: ExprKind::Builtin(Builtin::SortedStringKeys, dictionaries),
                });
            }
        }
        let input = self.capture_consumer_input(input, &mut body, &mut clear);
        // Only an immediate lambda over its own argument has no observable
        // key function effects. Check it normally before trying the projection.
        let field_sort = if !self.graph.plain_native
            && let Iteration::Container {
                iterable,
                items: false,
            } = &input
            && iterable.ty == Type::JsonValue
            && let Ok(Some(f)) = key
            && let Some(lambda) = f.as_lambda_expr()
            && let Some(params) = &lambda.parameters()
            && let Some(param) = params.iter_non_variadic().next()
            && let ast::ExprKind::Subscript(index) = lambda.body().classify()
            && let ast::ExprKind::Name(row) = index.value().classify()
            && row.id() == param.name().as_str()
            && let ast::ExprKind::StringLiteral(name) = index.slice().classify()
        {
            Some((iterable.clone(), name.value().to_string()))
        } else {
            None
        };
        let input = self.prepare_iteration(input, &call, false)?;
        self.hint_empty_iteration(&input, Some(input_hint.unwrap_or(Type::Int)));
        let pulled = self.locals[input.value];

        let (callback, reverse) = self.sort_options(call, key, pulled, &mut body, &mut clear)?;
        if callback.is_none() {
            // The surrounding check can continue after a refused sort.
            self.sortable_key(pulled, &call)
                .inspect_err(|_| self.forget_pull_writes(&input))?;
        }
        let object_key = matches!(callback, Some(SortCallback::Value { slot, .. })
            if self.types.signature(self.locals[slot])
                .is_some_and(|(parameters, _)| parameters.as_slice() == [Type::ObjectValue]));
        let (storage, keys) = if element == Some(Type::ObjectValue)
            && pulled == Type::Str
            && (callback.is_none() || object_key)
        {
            let keys = if callback.is_none() {
                SortKeys::ObjectText
            } else {
                SortKeys::Stored
            };
            (Type::ObjectValue, keys)
        } else {
            (pulled, SortKeys::Stored)
        };
        let (mut collection, result) = self.collect_list_body(
            Iteration::Prepared(input),
            storage,
            &call,
            |checker, result, value| {
                let value = if storage != pulled {
                    checker.coerce(value, storage, &call)?
                } else {
                    value
                };
                Ok(vec![Statement::Expr(Expr {
                    ty: Type::None,
                    kind: ExprKind::Builtin(Builtin::Append, vec![checker.local(result), value]),
                })])
            },
        )?;
        clear.push(result);
        self.sort_values(
            call,
            result,
            (callback, keys),
            reverse.clone(),
            &mut collection,
            &mut clear,
        )?;
        if let Some((input, field)) = field_sort {
            let ty = self.locals[result];
            let optional = self.types.optional(ty);
            let slot = self.hidden(optional);
            clear.push(slot);
            body.push(Statement::Assign(
                slot,
                Expr {
                    ty: optional,
                    kind: ExprKind::Builtin(Builtin::JsonSortedField(field), vec![input, reverse]),
                },
            ));
            body.push(Statement::If(
                Expr {
                    ty: Type::Bool,
                    kind: ExprKind::Builtin(Builtin::IsNone, vec![self.local(slot)]),
                },
                collection,
                vec![Statement::Assign(
                    result,
                    Expr {
                        ty,
                        kind: ExprKind::Unwrap(Box::new(self.local(slot))),
                    },
                )],
            ));
        } else {
            body.extend(collection);
        }
        Ok(Expr::scope(body, self.local(result), clear))
    }

    pub(super) fn mutation_receiver(
        &self,
        value: Expr,
        node: &impl Ranged,
    ) -> Result<Expr, String> {
        if let Some(name) = self.types.static_list_name(value.ty) {
            return Err(error(
                self.source,
                node,
                &format!(
                    "runtime mutation of {name} is unsupported. Use list({name}) to make a mutable copy"
                ),
            ));
        }
        // Only the original JSON root owns a mutable list. Nested views may be shared.
        if self.types.element(value.ty) == Some(Type::JsonObject) {
            return Err(error(
                self.source,
                node,
                "lists of read-only document object views cannot be mutated",
            ));
        }
        if value.ty == Type::JsonRoot {
            return Ok(json::select(
                value,
                self.types.list(Type::JsonValue),
                None,
                None,
            ));
        }
        Ok(value)
    }

    /// Bind reverse on an instance or as a descriptor. The receiver and
    /// every argument are evaluated before a rejected call raises TypeError.
    pub(super) fn sequence_reverse(
        &mut self,
        sequence: ReverseSequence,
        receiver: Option<Expr>,
        call: ast::ExprCall<'_>,
    ) -> Result<Expr, String> {
        calls::reject_unpacking(call, self.source)?;
        let args = &call.arguments();
        let skip = usize::from(receiver.is_none());
        let mut receiver = if let Some(receiver) = receiver {
            Some(receiver)
        } else {
            args.args()
                .first()
                .map(|arg| self.evaluated_argument(arg))
                .transpose()?
        };
        let (owner, descriptor, builtin) = match sequence {
            ReverseSequence::List => {
                if let Some(value) = receiver.take() {
                    receiver = Some(self.mutation_receiver(value, &call)?);
                }
                ("list", "list", Builtin::ListReverse)
            }
            ReverseSequence::Deque => ("deque", "collections.deque", Builtin::DequeReverse),
        };
        let accepts = |ty| match sequence {
            ReverseSequence::List => self.types.element(ty).is_some(),
            ReverseSequence::Deque => self.types.deque_element(ty).is_some(),
        };
        let extra = args.args().len().saturating_sub(skip);
        let message = match receiver.as_ref() {
            None => {
                self.graph
                    .checked_missing_argument(self.module, call.range());
                format!("unbound method {owner}.reverse() needs an argument")
            }
            Some(value) if !accepts(value.ty) => {
                let name = match value.ty {
                    Type::None => "NoneType".to_owned(),
                    Type::PlainObject => "object".to_owned(),
                    Type::Deque(_) => "collections.deque".to_owned(),
                    Type::ListInt | Type::List(_) => "list".to_owned(),
                    Type::StrLiteral(_) => "str".to_owned(),
                    Type::Bool | Type::Int | Type::Float | Type::Str | Type::Bytes => {
                        self.type_name(value.ty)
                    }
                    Type::Set(_) => "set".to_owned(),
                    Type::Tuple(_) if self.types.namedtuple_definition(value.ty).is_none() => {
                        "tuple".to_owned()
                    }
                    Type::Dict(_)
                        if !self.types.is_counter(value.ty)
                            && !self.types.is_default_sequence_dict(value.ty) =>
                    {
                        "dict".to_owned()
                    }
                    _ => {
                        return Err(error(
                            self.source,
                            &call,
                            &format!(
                                "{owner}.reverse requires an exact native {owner} or known descriptor receiver"
                            ),
                        ));
                    }
                };
                format!(
                    "descriptor 'reverse' for '{descriptor}' objects doesn't apply to a '{name}' object"
                )
            }
            Some(_) if !args.keywords().is_empty() => {
                format!("{owner}.reverse() takes no keyword arguments")
            }
            Some(_) if extra != 0 => {
                format!("{owner}.reverse() takes no arguments ({extra} given)")
            }
            Some(_) => {
                return Ok(Expr {
                    ty: Type::None,
                    kind: ExprKind::Builtin(builtin, vec![receiver.unwrap()]),
                });
            }
        };
        self.graph.checked_overload(self.module, call.range());
        self.graph
            .checked_keywords(self.module, args.keywords().iter().map(|node| node.range()));
        for arg in args.args().iter().skip(skip) {
            self.graph.checked_excess_argument(self.module, arg.range());
        }
        let mut values: Vec<_> = receiver.into_iter().collect();
        for arg in args
            .args()
            .iter()
            .skip(skip)
            .chain(args.keywords().iter().map(|kw| kw.value()))
        {
            values.push(self.evaluated_argument(arg)?);
        }
        Ok(calls::type_error(Type::None, values, message))
    }

    /// Keeps the receiver identity and argument order. A key can observe or mutate
    /// the temporarily empty list, so restoration must run on every completion.
    pub(super) fn list_sort(
        &mut self,
        receiver: Expr,
        call: ast::ExprCall<'_>,
    ) -> Result<Expr, String> {
        if !call.arguments().args().is_empty() {
            return Err(error(
                self.source,
                &call,
                "list.sort accepts only keyword arguments",
            ));
        }
        let ty = receiver.ty;
        let element = self.types.element(ty).unwrap();
        let target = self.hidden(ty);
        let mut body = vec![Statement::Assign(target, receiver)];
        let mut clear = vec![target];
        let (callback, reverse) =
            self.sort_options(call, Self::sort_key(call), element, &mut body, &mut clear)?;
        if callback.is_some() || self.has_key_order_method(element) {
            let original = self.hidden(ty);
            let completed = self.hidden(Type::Bool);
            clear.extend([original, completed]);
            body.push(Statement::Assign(
                original,
                Expr {
                    ty,
                    kind: ExprKind::Builtin(Builtin::SortDetach, vec![self.local(target)]),
                },
            ));
            body.push(Statement::Assign(completed, Expr::boolean(false)));
            let mut sorting = Vec::new();
            self.sort_values(
                call,
                original,
                (callback, SortKeys::Stored),
                reverse,
                &mut sorting,
                &mut clear,
            )?;
            sorting.push(Statement::Assign(completed, Expr::boolean(true)));
            body.push(Statement::Try {
                body: sorting,
                handlers: Vec::new(),
                orelse: Vec::new(),
                finalbody: vec![Statement::Expr(Expr {
                    ty: Type::None,
                    kind: ExprKind::Builtin(
                        Builtin::SortRestore,
                        vec![
                            self.local(target),
                            self.local(original),
                            self.local(completed),
                        ],
                    ),
                })],
            });
        } else {
            self.sortable_key(element, &call)?;
            self.sort_values(
                call,
                target,
                (callback, SortKeys::Stored),
                reverse,
                &mut body,
                &mut clear,
            )?;
        }
        Ok(Expr {
            ty: Type::None,
            kind: ExprKind::Scope {
                body,
                value: Box::new(Expr::none()),
                clear,
            },
        })
    }

    /// Find the key without evaluating any keyword or changing diagnostics.
    fn sort_key(
        call: ast::ExprCall<'_>,
    ) -> std::result::Result<Option<ast::Expr<'_>>, ast::Keyword<'_>> {
        let mut names = HashSet::new();
        let mut key = None;
        for keyword in call.arguments().keywords() {
            let name = keyword.arg().as_ref().map(|name| name.as_str());
            if !matches!(name, Some("key" | "reverse")) || !names.insert(name) {
                return Err(keyword);
            }
            if name == Some("key") {
                key = Some(keyword.value());
            }
        }
        Ok(key)
    }

    fn sort_options(
        &mut self,
        call: ast::ExprCall<'_>,
        key: std::result::Result<Option<ast::Expr<'_>>, ast::Keyword<'_>>,
        element: Type,
        body: &mut Vec<Statement>,
        clear: &mut Vec<usize>,
    ) -> Result<(Option<SortCallback>, Expr), String> {
        if let Err(keyword) = key {
            return Err(error(
                self.source,
                &keyword,
                "sort accepts key and reverse once each",
            ));
        }
        let mut callback = None;
        let mut reverse = Expr::boolean(false);
        for keyword in call.arguments().keywords() {
            let value = match keyword.arg().as_ref().unwrap().as_str() {
                "key" => {
                    if let ast::ExprKind::Lambda(lambda) = keyword.value().classify() {
                        let item = self.hidden(element);
                        clear.push(item);
                        // Read captured locals on each key call, after exhausting the input.
                        let key = self.immediate_lambda(lambda, vec![self.local(item)])?;
                        callback = Some(SortCallback::Immediate { item, key });
                        continue;
                    }
                    self.sort_callback(keyword.value(), element)?
                }
                "reverse" => self.expr_expected(keyword.value(), Type::Bool)?,
                _ => unreachable!("keyword names were checked"),
            };
            let slot = self.hidden(value.ty);
            clear.push(slot);
            if keyword.arg().as_ref().unwrap() == "reverse" {
                reverse = self.local(slot);
            } else if self.locals[slot] != Type::None {
                let declaration = if let Some([input]) = call.arguments().args().as_array()
                    && self.literal_callback_items(input)
                    && let Some((params, _)) = self.types.signature(value.ty)
                    && let [item] = params.as_slice()
                {
                    self.item_declaration(keyword.value(), &value, *item)
                } else {
                    None
                };
                callback = Some(SortCallback::Value { slot, declaration });
            }
            body.push(Statement::Assign(slot, value));
        }
        Ok((callback, reverse))
    }

    /// Collects keys in forward order before applying one stable permutation.
    fn sort_values(
        &mut self,
        call: ast::ExprCall<'_>,
        result: usize,
        (callback, source): (Option<SortCallback>, SortKeys),
        reverse: Expr,
        body: &mut Vec<Statement>,
        clear: &mut Vec<usize>,
    ) -> Result<(), String> {
        let element = self.types.element(self.locals[result]).unwrap();
        if let Some(SortCallback::Value { slot, .. }) = callback
            && let Type::CmpKey(frame, _) = self.locals[slot]
        {
            body.push(Statement::Expr(self.sort_cmp_key(
                self.local(result),
                self.local(slot),
                frame,
                element,
                reverse,
                &call,
            )?));
            return Ok(());
        }
        let (source, mut operands) = if let Some(callback) = callback {
            let key = match &callback {
                SortCallback::Value { slot, .. } => {
                    self.types.signature(self.locals[*slot]).unwrap().1
                }
                SortCallback::Immediate { key, .. } => key.ty,
            };
            self.sortable_key(key, &call)?;
            let key_list = self.types.list(key);
            let keys = self.hidden(key_list);
            clear.push(keys);
            body.push(Statement::Assign(
                keys,
                Expr {
                    ty: key_list,
                    kind: ExprKind::List(Vec::new()),
                },
            ));
            body.extend(self.expand_items(
                Iteration::Container {
                    iterable: self.local(result),
                    items: false,
                },
                &call,
                |checker, value| {
                    let mut steps = Vec::new();
                    let key = match &callback {
                        SortCallback::Immediate { item, key } => {
                            steps.push(Statement::Assign(*item, value));
                            key.clone()
                        }
                        SortCallback::Value { slot, declaration } => {
                            let (parameters, _) =
                                checker.types.signature(checker.locals[*slot]).unwrap();
                            let [parameter] = parameters.as_slice() else {
                                return Err(error(
                                    checker.source,
                                    &call,
                                    "sorted key requires one positional parameter",
                                ));
                            };
                            Expr {
                                ty: key,
                                kind: ExprKind::Invoke {
                                    callable: Box::new(checker.local(*slot)),
                                    args: ir::CallArgs::positional(vec![
                                        checker.coerce(value, *parameter, &call).map_err(
                                            |error| error.expected_from(*declaration, call.range()),
                                        )?,
                                    ]),
                                },
                            }
                        }
                    };
                    steps.push(Statement::Expr(Expr {
                        ty: Type::None,
                        kind: ExprKind::Builtin(Builtin::Append, vec![checker.local(keys), key]),
                    }));
                    Ok(steps)
                },
            )?);
            (
                SortKeys::Stored,
                vec![self.local(result), self.local(keys), reverse],
            )
        } else {
            let operands = match source {
                SortKeys::Stored => vec![self.local(result), self.local(result), reverse],
                SortKeys::ObjectText => vec![self.local(result), reverse],
            };
            (source, operands)
        };
        let mut sort = Builtin::SortByKeys(source);
        if matches!(source, SortKeys::Stored) {
            let key = self.types.element(operands[1].ty).unwrap();
            if !self.types.sortable_key(key) {
                operands.insert(2, self.key_comparator(key, &call)?);
                sort = Builtin::SortByComparator;
            }
        }
        body.push(Statement::Expr(Expr {
            ty: Type::None,
            kind: ExprKind::Builtin(sort, operands),
        }));
        Ok(())
    }

    /// Adapt the native rich comparison to the cmp_to_key convention. The
    /// sorting loop only needs the sign and must never call the opposite order.
    fn key_comparator(&mut self, key: Type, at: &impl Ranged) -> Result<Expr, String> {
        let mut helper = Checker::new(
            self.graph,
            self.module,
            self.functions,
            self.classes,
            self.types,
            self.helpers,
            self.globals,
        );
        let left = helper.hidden(key);
        let right = helper.hidden(key);
        let less = helper.record_order(helper.local(left), helper.local(right), CmpOp::Lt, at)?;
        let result = Expr {
            ty: Type::Int,
            kind: ExprKind::Conditional(
                Box::new(less),
                Box::new(Expr::integer(-1)),
                Box::new(Expr::integer(0)),
            ),
        };
        let id = self.helpers.reserve();
        self.helpers.finish(
            id,
            comprehensions::Helper {
                module: self.module,
                function: ir::Function {
                    params: vec![left, right],
                    returns: Type::Int,
                    locals: helper.locals,
                    body: vec![Statement::Return(result)],
                },
                calls: helper.calls,
                binding_reads: helper.binding_reads.into_inner(),
                source_frame: false,
            },
        );
        self.calls.insert(id);
        Ok(Expr {
            ty: self.types.callable(vec![key, key], Type::Int),
            kind: ExprKind::Callable {
                function: id,
                receiver: None,
            },
        })
    }

    fn has_key_order_method(&self, ty: Type) -> bool {
        match ty {
            Type::Class(c) => {
                let class = &self.classes.declarations.definitions[c];
                class.concrete_methods.contains("__lt__")
                    || class.concrete_methods.contains("__gt__")
                    || class.ordering_root.is_some()
            }
            Type::Tuple(_) => self
                .types
                .fields(ty)
                .unwrap()
                .into_iter()
                .any(|f| self.has_key_order_method(f)),
            _ => false,
        }
    }

    /// Learn the callback input from the already checked iterable.
    fn sort_callback(&mut self, expression: ast::Expr<'_>, input: Type) -> Result<Expr, String> {
        let value = if let Some(Binding::Definition(definition)) = self.resolve(expression)
            && let Some(signature) = self.functions.get(&definition).cloned()
        {
            if signature.params.len() == 1
                && let Some(inference) = self.inference
            {
                inference.learn_parameter(signature.id, 0, input);
            }
            self.callable_value(&signature, None, None, &expression)?
        } else {
            self.expr(expression)?
        };
        if matches!(value.ty, Type::Unrepresented | Type::ObjectValue) {
            return Err(self.unsupported_builtin("a live sort key", &expression));
        }
        if !matches!(value.ty, Type::None | Type::CmpKey(..))
            && self.types.signature(value.ty).is_none()
        {
            return Err(error(
                self.source,
                &expression,
                "sorted key requires an exact Callable or None",
            ));
        }
        Ok(value)
    }

    fn sortable_key(&self, ty: Type, node: &impl Ranged) -> Result<(), String> {
        if self.types.sortable_key(ty) || self.has_key_order_method(ty) {
            Ok(())
        } else if ty == Type::Unrepresented || ty.is_path() {
            Err(self.unsupported_builtin("comparing Python sort keys", node))
        } else {
            Err(error(
                self.source,
                node,
                "sorted keys require int, bool, str, bytes, list[int], POSIX paths, or fixed tuples of ordered scalar fields. Float fields are supported only in flat tuples",
            ))
        }
    }

    /// Joins only after exhausting the iterable; callbacks run while both the
    /// separator and all previously yielded string owners remain rooted.
    pub(super) fn join_call(
        &mut self,
        receiver: Expr,
        call: ast::ExprCall<'_>,
    ) -> Result<Expr, String> {
        self.reject_builtin_keywords(call)?;
        let Some([source]) = call.arguments().args().as_array() else {
            return Err(error(
                self.source,
                &call,
                "str.join requires one string iterable",
            ));
        };
        if self.joined_lines.finishes_buffer(call.range()) {
            return Ok(Expr {
                ty: Type::Str,
                kind: ExprKind::Builtin(Builtin::JoinBufferFinish, vec![self.expr(source)?]),
            });
        }

        self.join_parts(receiver, source, call, JoinStyle::Plain)
    }

    /// Quote or convert each yielded item before asking for the next one.
    pub(super) fn join_parts(
        &mut self,
        receiver: Expr,
        source: ast::Expr<'_>,
        call: ast::ExprCall<'_>,
        style: JoinStyle,
    ) -> Result<Expr, String> {
        let input = if style == JoinStyle::WindowsCommand
            && let Some(iterable) = self.command_list(source)?
        {
            Iteration::Container {
                iterable,
                items: false,
            }
        } else if style == JoinStyle::Plain {
            let mut join = row_joins::RowJoin {
                separator: &receiver,
                source,
                site: self.call_origin(call),
                result: None,
            };
            let input = self.expansion_source(source, Some(Type::Str), Some(&mut join))?;
            if let Some(result) = join.result {
                return Ok(result);
            }
            input.into_iteration(self, source)?
        } else {
            self.expansion_input(source, None)?
        };
        if style == JoinStyle::WindowsCommand
            && let Iteration::Container { iterable, .. } = &input
            && let Some(name) = match iterable.ty {
                Type::None => Some("NoneType"),
                Type::Int => Some("int"),
                Type::Bool => Some("bool"),
                Type::Float => Some("float"),
                Type::Path => Some("PosixPath"),
                Type::PurePath(ir::PathFlavor::Posix) => Some("PurePosixPath"),
                Type::PurePath(ir::PathFlavor::Windows) => Some("PureWindowsPath"),
                _ => None,
            }
        {
            return self.sys_type_error(
                call,
                Type::Str,
                format!("'{name}' object is not iterable"),
            );
        }
        let mut scope = calls::ArgumentScope::default();
        let (separator, parts) = match input {
            Iteration::Container {
                iterable,
                items: false,
            } if style == JoinStyle::Plain && self.types.is_string_sequence(iterable.ty) => {
                (receiver, iterable)
            }
            Iteration::Container {
                iterable,
                items: false,
            } if style == JoinStyle::Plain
                && self.types.element(iterable.ty) == Some(Type::ObjectValue)
                && matches!(iterable.ty, Type::List(_)) =>
            {
                // Validate the original elements at runtime, after both
                // expressions have run. Only this join's static overload
                // is discharged. Nested calls and stores stay checked.
                self.graph.checked_overload(self.module, call.range());
                return Ok(Expr {
                    ty: Type::Str,
                    kind: ExprKind::Builtin(Builtin::ObjectListJoin, vec![receiver, iterable]),
                });
            }
            input => {
                // Pool roots live for the program. Hold any computed separator before pulling.
                let separator = if matches!(receiver.kind, ExprKind::Str(_)) {
                    receiver
                } else {
                    scope.hold(self, receiver)
                };
                let parts =
                    self.collect_list_with(input, Some(Type::Str), &call, |checker, value| {
                        match style {
                            JoinStyle::Plain => Ok(value),
                            JoinStyle::Shell => checker.shlex_quote_value(value, call),
                            JoinStyle::WindowsCommand => {
                                let path = Self::string_value(checker.fspath(value, source)?);
                                Ok(Expr {
                                    ty: Type::Str,
                                    kind: ExprKind::Builtin(
                                        Builtin::process(
                                            ir::ProcessOperation::QuoteCommandArgument,
                                        ),
                                        vec![path],
                                    ),
                                })
                            }
                        }
                    })?;
                (separator, parts)
            }
        };
        if !self.graph.plain_native
            && style == JoinStyle::Plain
            && let ast::ExprKind::ListComp(comp) = source.classify()
        {
            if let Some(join) = self.join_set_words(&separator, comp) {
                return Ok(scope.finish(join));
            }
            if matches!(&separator.kind, ExprKind::Str(s) if s.is_empty())
                && let Some(repeat) = repeated_join(&parts)
            {
                return Ok(scope.finish(repeat));
            }
        }
        Ok(scope.finish(Expr {
            ty: Type::Str,
            kind: ExprKind::Builtin(Builtin::StringJoin, vec![separator, parts]),
        }))
    }

    /// Dynamic receivers support a closed set of named field layouts.
    pub(super) fn string_format_call(
        &mut self,
        receiver: Expr,
        call: ast::ExprCall<'_>,
        method: ast::ExprAttribute<'_>,
    ) -> Result<Expr, String> {
        calls::reject_unpacking(call, self.source)?;
        if let ast::ExprKind::StringLiteral(template) = method.value().classify() {
            return self.literal_format(template.value().to_str(), call);
        }
        if !call.arguments().args().is_empty() {
            // Specialize only an immutable module slot. Keep its evaluation
            // before arguments so initialization-order checks still apply.
            if let ExprKind::Builtin(Builtin::GlobalGet(slot), _) = &receiver.kind
                && let Some(Binding::Value(definition)) = self.resolve(method.value())
                && self.globals.slot(definition, 0) == Some(*slot)
                && let ast::StmtKind::Assign(store) = self.graph.modules[definition.module]
                    .parsed
                    .suite()
                    .at(definition.statement)
                    .classify()
                && let ast::ExprKind::StringLiteral(template) = store.value().classify()
            {
                let result = self.literal_format(template.value().to_str(), call)?;
                return Ok(Expr::scope(vec![Statement::Expr(receiver)], result, vec![]));
            }
            return Err(error(
                self.source,
                &call,
                "positional str.format requires a literal template",
            ));
        }
        let mut fields = vec![receiver];
        let mut layout = Vec::with_capacity(call.arguments().len());
        for keyword in call.arguments().keywords() {
            let value = self.expr(keyword.value())?;
            let value = if matches!(value.ty, Type::StrLiteral(_)) {
                Self::string_value(value)
            } else {
                value
            };
            if !self.types.named_format_field(value.ty) {
                return Err(error(
                    self.source,
                    &keyword,
                    "dynamic str.format requires a supported scalar or homogeneous sequence field",
                ));
            }
            // A dynamic !r needs the member, even when !s would use its value.
            fields.push(value);
            layout.push(keyword.arg().as_ref().expect("checked keyword").to_string());
        }
        Ok(Expr {
            ty: Type::Str,
            kind: ExprKind::Builtin(Builtin::StringFormat(layout), fields),
        })
    }

    pub(super) fn replace_call(
        &mut self,
        receiver: Expr,
        call: ast::ExprCall<'_>,
    ) -> Result<Expr, String> {
        let Some((old, new, count)) = replace_arguments(call) else {
            return Err(self.unsupported_builtin("str.replace", &call));
        };
        let mut string_argument = |node: ast::Expr<'_>| {
            if fixed_replace_operand(call, node) {
                let value = self
                    .expr(node)
                    .map_err(|_| self.unsupported_builtin("str.replace", &call))?;
                self.coerce(value, Type::Str, &node)
            } else {
                self.expr_expected(node, Type::Str)
                    .map_err(|_| self.unsupported_builtin("str.replace", &call))
            }
        };
        let old = string_argument(old)?;
        let new = string_argument(new)?;
        let mut args = vec![receiver, old, new];
        if let Some(count) = count {
            let count = powers::integer(self.expr(count)?);
            if count.ty != Type::Int {
                return Err(self.unsupported_builtin("str.replace", &call));
            }
            args.push(count);
        }
        Ok(Expr {
            ty: Type::Str,
            kind: ExprKind::Builtin(Builtin::StringReplace, args),
        })
    }

    pub(super) fn abs_call(&mut self, call: ast::ExprCall<'_>) -> Result<Expr, String> {
        self.reject_builtin_keywords(call)?;
        let Some([value]) = call.arguments().args().as_array() else {
            return Err(error(self.source, &call, "abs requires one int or float"));
        };
        if self.complex_source(value) && self.unshadowed_builtin(call.func(), "abs") {
            return self.complex_read(value, None);
        }
        let mut value = self.expr(value)?;
        if value.ty == Type::Bool {
            value = Expr {
                ty: Type::Int,
                kind: ExprKind::Builtin(Builtin::Int(None), vec![value]),
            };
        }
        if !matches!(value.ty, Type::Int | Type::Float) {
            return Err(error(self.source, &call, "abs requires one int or float"));
        }
        Ok(Expr {
            ty: value.ty,
            kind: ExprKind::Builtin(Builtin::Abs, vec![value]),
        })
    }

    /// A stream may be passed by keyword before the prompt. Bind operands
    /// first, including echo_char, and enter terminal mode only at the call.
    pub(super) fn getpass(&mut self, call: ast::ExprCall<'_>) -> Result<Expr, String> {
        let params = [
            calls::parameter("prompt", Type::Str, Some(unpacking::string("Password: "))),
            calls::parameter("stream", Type::None, Some(Expr::none())),
            calls::ParameterKind::KeywordOnly.parameter(
                "echo_char",
                Type::None,
                Some(Expr::none()),
            ),
        ];
        let args = self.arguments_with(call, &params, None, |checker, index, arg| match index {
            0 => checker.expr_expected(arg, Type::Str),
            1 => {
                let value = checker.expr(arg)?;
                let stream = checker.types.payload(value.ty).unwrap_or(value.ty);
                if matches!(stream, Type::None | Type::TextIO | Type::StringIO) {
                    Ok(value)
                } else {
                    Err(checker.unsupported_builtin("getpass stream", &arg))
                }
            }
            _ => {
                let value = checker.expr(arg)?;
                if value.ty == Type::None
                    || checker.types.payload(value.ty) == Some(Type::Str)
                    || value.ty == Type::Str
                {
                    Ok(value)
                } else {
                    Err(checker.unsupported_builtin("getpass echo_char", &arg))
                }
            }
        })?;
        Ok(self.ordered_builtin(Builtin::GetPass, Type::Str, args))
    }

    /// Evaluate the prompt before selecting stdout, then run its Python string conversion.
    pub(super) fn input_prompt(
        &mut self,
        prompt: Expr,
        call: ast::ExprCall<'_>,
    ) -> Result<Expr, String> {
        let mut scope = calls::ArgumentScope::default();
        let prompt = scope.hold(self, prompt);
        let output = scope.hold(
            self,
            Expr {
                ty: Type::TextIO,
                kind: ExprKind::Builtin(Builtin::InputSelectStdout, vec![]),
            },
        );
        let prompt = if matches!(prompt.ty, Type::StrLiteral(_)) {
            literals::view(prompt, Type::Str)
        } else {
            prompt
        };
        let text = self.checked_string(prompt, call)?;
        Ok(scope.finish(Expr {
            ty: Type::Str,
            kind: ExprKind::Builtin(Builtin::InputFinish, vec![output, text]),
        }))
    }

    /// Render one checked value with builtin str, independent of a local binding named str.
    pub(super) fn checked_string(
        &mut self,
        value: Expr,
        at: ast::ExprCall<'_>,
    ) -> Result<Expr, String> {
        let ty = value.ty;
        if ty == Type::Unrepresented {
            return Err(self.unsupported_builtin("str", &at));
        }
        if matches!(ty, Type::Calendar(_)) {
            return Ok(calendar::format_builtin("str", vec![value]));
        }
        if let Some(text) = self.patch_builtin("str", &value) {
            return Ok(text);
        }
        if matches!(
            self.types.payload(ty),
            Some(
                Type::Str
                    | Type::Class(_)
                    | Type::Exception
                    | Type::NamedException(_)
                    | Type::ImportException
                    | Type::TimeoutExpired
            )
        ) || self
            .types
            .payload(ty)
            .is_some_and(|payload| self.builtin_path_display(payload))
        {
            return self.optional_text(value, at);
        }
        if self.builtin_path_display(ty) {
            return self.path_text(value, &at);
        }
        if ty == Type::PathInfo {
            return Ok(paths::operation(
                ir::PathOperation::InfoRepr,
                Type::Str,
                vec![value],
            ));
        }
        if ty == Type::LogRecord {
            return Ok(logging_records::op(
                ir::LogRecordOperation::Repr,
                Type::Str,
                vec![value],
            ));
        }
        let op = match ty {
            Type::Enum(_) => Builtin::EnumString,
            Type::StrEnum(_) | Type::IntEnum(_) => Builtin::StrEnumValue,
            Type::BuiltinClass
            | Type::PlainObject
            | Type::StrDescriptor(_)
            | Type::Placeholder(_) => Builtin::Repr,
            Type::Int => self.checked_builtin_call(Builtin::Str, at, std::slice::from_ref(&value)),
            Type::Float
            | Type::Bool
            | Type::Str
            | Type::Bytes
            | Type::None
            | Type::ObjectValue
            | Type::Exception
            | Type::NamedException(_)
            | Type::ImportException
            | Type::TimeoutExpired
            | Type::JsonRoot
            | Type::JsonObject
            | Type::JsonValue => Builtin::Str(None),
            _ => {
                return match self.structured_display("str", &value, &at)? {
                    Some(text) => Ok(text),
                    None => Err(self.unsupported_builtin("str", &at)),
                };
            }
        };
        let text = Expr {
            ty: Type::Str,
            kind: ExprKind::Builtin(op, vec![value]),
        };
        Ok(text)
    }

    fn checked_repr(
        &mut self,
        ty: Type,
        at: &impl Ranged,
        diagnostic: &str,
    ) -> Result<Builtin, String> {
        if dataclass_values::can_format(ty, self.types, self.classes) {
            return Ok(Builtin::Repr);
        }
        let methods = self
            .field_repr_methods(ty, at)?
            .ok_or_else(|| error(self.source, at, diagnostic))?;
        self.calls.extend(&methods);
        Ok(Builtin::ReprWithMethods(methods))
    }

    /// Preserve the checked representation and field checks of lists, tuples and records.
    pub(super) fn structured_display(
        &mut self,
        name: &str,
        value: &Expr,
        at: &impl Ranged,
    ) -> Result<Option<Expr>, String> {
        let ty = value.ty;
        if self.types.is_line_stream(ty) || self.types.element(ty) == Some(Type::ObjectValue) {
            return Ok(Some(Expr {
                ty: Type::Str,
                kind: ExprKind::Builtin(Builtin::Repr, vec![value.clone()]),
            }));
        }
        if !dataclass_values::repr_supported(ty, self.types) {
            return Ok(None);
        }
        let container = self.types.element(ty).is_some() || matches!(ty, Type::Set(_));
        if name == "repr" || (matches!(name, "str" | "print") && container) {
            let diagnostic = if name == "print" {
                "generated repr cannot format resource, callable, or custom-repr fields"
            } else {
                "generated repr cannot format resource or callable fields"
            };
            return Ok(Some(Expr {
                ty: Type::Str,
                kind: ExprKind::Builtin(
                    self.checked_repr(ty, at, diagnostic)?,
                    vec![value.clone()],
                ),
            }));
        }
        if matches!(
            ty,
            Type::Class(_)
                | Type::Hash
                | Type::CsvRow
                | Type::SysImplementation
                | Type::CompletedProcess(..)
                | Type::Context
                | Type::ContextMissing
                | Type::ContextVar(_)
                | Type::ContextToken(_)
                | Type::ForwardRef(_)
                | Type::ModuleSpec(_)
                | Type::SimpleNamespace(_)
                | Type::Dict(_)
                | Type::Tuple(_)
                | Type::VarTuple(_)
                | Type::StringIterable
        ) || matches!(self.types.payload(ty), Some(Type::Int | Type::VarTuple(_)))
        {
            return self.record_text(value.clone(), at).map(Some);
        }
        Ok(self.scalar_union_text(value))
    }

    /// A checked literal uses the same numeric lowering and native scalar
    /// grammar (including Unicode alignment) as an f-string field.
    pub(super) fn literal_format_value(
        &mut self,
        value: Expr,
        spec: &str,
        at: ast::ExprCall<'_>,
    ) -> Result<Expr, String> {
        let value = Self::string_value(value);
        if spec.is_empty() {
            return self.scalar_field(&at, ast::ConversionFlag::None, None, value);
        }
        if let Some(format) = NumericField::parse(spec)
            && (matches!(value.ty, Type::Int | Type::Bool)
                || (value.ty == Type::Float && matches!(format, NumericField::Float { .. })))
        {
            return self.scalar_field(&at, ast::ConversionFlag::None, Some(format), value);
        }
        Ok(Expr {
            ty: Type::Str,
            kind: ExprKind::Builtin(
                Builtin::FormatField(Default::default()),
                vec![value, unpacking::string(spec)],
            ),
        })
    }

    pub(super) fn hex_call(&mut self, call: ast::ExprCall<'_>) -> Result<Expr, String> {
        calls::reject_unpacking(call, self.source)?;
        let args = &call.arguments();
        let (Some([arg]), Some([])) = (args.args().as_array(), args.keywords().as_array()) else {
            return self.one_positional_error(call, "hex", "number", Type::Str);
        };
        let value = self.expr(arg)?;
        if !matches!(value.ty, Type::Int | Type::Bool) {
            return Err(error(self.source, &arg, "hex() requires an int or bool"));
        }
        self.literal_format_value(value, "#x", call)
    }

    /// Decimal integer fields keep their full precision. Fixed-point and
    /// percentage fields use Python's checked integer-to-float conversion.
    pub(super) fn prepare_field(
        &mut self,
        field: ast::InterpolatedElement<'_>,
        conversion: ast::ConversionFlag,
    ) -> Result<fstrings::FieldValue, String> {
        use fstrings::FieldValue::{Formatted, Operand};
        let operand = |checker: &mut Self| checker.expr(field.expression()).map(Operand);
        let mut specification = String::new();
        if let Some(spec) = &field.format_spec() {
            for part in spec.elements() {
                let ast::InterpolatedStringElementKind::Literal(literal) = part.classify() else {
                    return operand(self);
                };
                specification.push_str(literal.value());
            }
        }
        if conversion == ast::ConversionFlag::Ascii {
            return if specification.is_empty() {
                self.ascii_expr(field.expression()).map(Formatted)
            } else {
                operand(self)
            };
        }
        let format = if specification.is_empty() {
            None
        } else if let Some(numeric) = NumericField::parse(&specification) {
            Some(numeric)
        } else {
            return operand(self);
        };
        if format.is_none()
            && let Some(text) = self.unittest_failure_repr(field.expression())?
        {
            return Ok(Formatted(text));
        }
        let value = self.expr(field.expression())?;
        if field.format_spec().is_none()
            && ((value.ty == Type::Str || value.ty.is_path())
                && conversion == ast::ConversionFlag::None
                || value.ty == Type::Str && conversion == ast::ConversionFlag::Repr)
        {
            let value = if conversion == ast::ConversionFlag::Repr {
                Expr {
                    ty: Type::Str,
                    kind: ExprKind::Builtin(Builtin::Repr, vec![value]),
                }
            } else {
                value
            };
            let formatted = Expr {
                ty: Type::Str,
                kind: ExprKind::Builtin(Builtin::FormatField(Default::default()), vec![value]),
            };

            return Ok(Formatted(formatted));
        }
        if value.ty == Type::Unrepresented {
            return Err(self.unsupported_builtin("this f-string field", &field));
        }
        self.scalar_field(&field, conversion, format, value)
            .map(Formatted)
    }

    fn scalar_field(
        &mut self,
        field: &impl Ranged,
        conversion: ast::ConversionFlag,
        format: Option<NumericField<'_>>,
        mut value: Expr,
    ) -> Result<Expr, String> {
        if conversion != ast::ConversionFlag::Repr {
            value = if matches!(value.ty, Type::Enum(_)) {
                Expr {
                    ty: Type::Str,
                    kind: ExprKind::Builtin(Builtin::EnumString, vec![value]),
                }
            } else {
                // IntEnum.__format__ uses the integer payload. A !r field
                // must still see the nominal member and its display policy.
                Self::enum_integer(Self::enum_text(value))
            };
        }
        if let Some(format) = format {
            match &format {
                NumericField::Decimal(_) | NumericField::Hex { .. }
                    if conversion != ast::ConversionFlag::None
                        || !matches!(value.ty, Type::Int | Type::Bool) =>
                {
                    let reason = match format {
                        NumericField::Decimal(_) => {
                            "decimal integer formats require an unconverted int or bool"
                        }
                        _ => "hexadecimal formats require an unconverted int or bool",
                    };
                    return Err(error(self.source, field, reason));
                }
                NumericField::Float { .. }
                    if conversion != ast::ConversionFlag::None
                        || !matches!(value.ty, Type::Int | Type::Float | Type::Bool) =>
                {
                    return Err(error(
                        self.source,
                        field,
                        "numeric format specifications require an unconverted int, float, or bool",
                    ));
                }
                _ => {}
            }
            let op = match format {
                NumericField::Decimal(sign) => return Ok(self.formatted_integer(value, sign)),
                NumericField::Hex {
                    width,
                    zero,
                    upper,
                    prefix,
                } => {
                    if value.ty == Type::Bool {
                        value = Expr {
                            ty: Type::Int,
                            kind: ExprKind::Builtin(Builtin::Int(None), vec![value]),
                        };
                    }
                    Builtin::HexFormat {
                        width,
                        zero,
                        upper,
                        prefix,
                    }
                }
                NumericField::Float {
                    precision,
                    percent,
                    positive_sign,
                } => {
                    if value.ty != Type::Float {
                        value = Expr {
                            ty: Type::Float,
                            kind: ExprKind::Builtin(Builtin::Float(None), vec![value]),
                        };
                    }
                    Builtin::FloatFormat {
                        precision,
                        percent,
                        positive_sign,
                    }
                }
            };
            return Ok(Expr {
                ty: Type::Str,
                kind: ExprKind::Builtin(op, vec![value]),
            });
        }
        if matches!(
            value.ty,
            Type::Exception | Type::ImportException | Type::NamedException(_)
        ) {
            let op = if conversion == ast::ConversionFlag::Repr {
                Builtin::ExceptionRepr
            } else {
                Builtin::ExceptionMessage
            };
            return Ok(Expr {
                ty: Type::Str,
                kind: ExprKind::Builtin(op, vec![value]),
            });
        }
        if matches!(value.ty, Type::Calendar(_)) {
            let name = if conversion == ast::ConversionFlag::Repr {
                "repr"
            } else {
                "str"
            };
            return Ok(calendar::format_builtin(name, vec![value]));
        }
        if conversion != ast::ConversionFlag::Repr
            && (matches!(value.ty, Type::Class(_) | Type::CompletedProcess(..))
                || self.tuple_class(value.ty).is_some())
        {
            return self.record_text(value, field);
        }
        if conversion == ast::ConversionFlag::Repr && matches!(value.ty, Type::Class(_)) {
            return self.record_repr(value, field);
        }
        if self.types.class_display(value.ty) {
            return Ok(Expr {
                ty: Type::Str,
                kind: ExprKind::Builtin(Builtin::Repr, vec![value]),
            });
        }
        if conversion == ast::ConversionFlag::Repr && value.ty == Type::ObjectValue {
            return Ok(Expr {
                ty: Type::Str,
                kind: ExprKind::Builtin(Builtin::ExceptionFieldRepr, vec![value]),
            });
        }
        if conversion == ast::ConversionFlag::Repr && matches!(value.ty, Type::PythonAst(_)) {
            return Ok(python_ast::operation(
                imre_ast::python_ast::AstOp::Repr,
                Type::Str,
                vec![value],
            ));
        }
        if conversion == ast::ConversionFlag::Repr && matches!(value.ty, Type::Document(_)) {
            return Ok(documents::op(ir::DocumentOp::Repr, Type::Str, vec![value]));
        }
        if conversion == ast::ConversionFlag::Repr
            || self.types.element(value.ty).is_some()
            || matches!(value.ty, Type::Set(_))
        {
            return Ok(Expr {
                ty: Type::Str,
                kind: ExprKind::Builtin(
                    self.checked_repr(
                        value.ty,
                        field,
                        "repr does not support resource or callable values",
                    )?,
                    vec![value],
                ),
            });
        }
        if value.ty.is_path() {
            return Ok(paths::operation(
                ir::PathOperation::Text,
                Type::Str,
                vec![value],
            ));
        }
        if let Some(ty @ (Type::Str | Type::StrEnum(_))) = self.types.payload(value.ty) {
            let slot = self.hidden(value.ty);
            let local = self.local(slot);
            let absent = Expr {
                ty: Type::Bool,
                kind: ExprKind::Builtin(Builtin::IsNone, vec![local.clone()]),
            };
            let present = Self::enum_text(Expr {
                ty,
                kind: ExprKind::Unwrap(Box::new(local)),
            });
            let none = Expr {
                ty: Type::Str,
                kind: ExprKind::Str("None".into()),
            };
            return Ok(Expr {
                ty: Type::Str,
                kind: ExprKind::Scope {
                    body: vec![Statement::Assign(slot, value)],
                    value: Box::new(Expr {
                        ty: Type::Str,
                        kind: ExprKind::Conditional(
                            Box::new(absent),
                            Box::new(none),
                            Box::new(present),
                        ),
                    }),
                    clear: vec![slot],
                },
            });
        }
        if let Some(text) = self.scalar_union_text(&value) {
            return Ok(text);
        }
        if !matches!(
            value.ty,
            Type::Int
                | Type::Float
                | Type::Bool
                | Type::Str
                | Type::Bytes
                | Type::None
                | Type::Exception
                | Type::ObjectValue
                | Type::ImportException
                | Type::TimeoutExpired
                | Type::JsonRoot
                | Type::JsonObject
                | Type::JsonValue
        ) {
            return Err(error(
                self.source,
                field,
                "unsupported value type for default f-string conversion",
            ));
        }
        Ok(if value.ty == Type::Str {
            value
        } else {
            Expr {
                ty: Type::Str,
                kind: ExprKind::Builtin(Builtin::Str(None), vec![value]),
            }
        })
    }

    fn formatted_integer(&mut self, mut value: Expr, sign: &str) -> Expr {
        if value.ty == Type::Bool {
            value = Expr {
                ty: Type::Int,
                kind: ExprKind::Builtin(Builtin::Int(None), vec![value]),
            };
        }
        let digits = |value| Expr {
            ty: Type::Str,
            kind: ExprKind::Builtin(Builtin::Str(None), vec![value]),
        };
        if matches!(sign, "" | "-") {
            return digits(value);
        }
        // Evaluate the field once even when deciding whether to add a sign.
        let slot = self.hidden(Type::Int);
        let local = self.local(slot);
        let nonnegative =
            pipelines::compare(Compare::GreaterEqual, local.clone(), Expr::integer(0));
        let digits = digits(local);
        let prefixed = unpacking::concat(unpacking::string(sign), digits.clone());
        Expr {
            ty: Type::Str,
            kind: ExprKind::Scope {
                body: vec![Statement::Assign(slot, value)],
                value: Box::new(Expr {
                    ty: Type::Str,
                    kind: ExprKind::Conditional(
                        Box::new(nonnegative),
                        Box::new(prefixed),
                        Box::new(digits),
                    ),
                }),
                clear: vec![slot],
            },
        }
    }
}

enum NumericField<'a> {
    Decimal(&'a str),
    Hex {
        width: u32,
        zero: bool,
        upper: bool,
        prefix: bool,
    },
    Float {
        precision: u32,
        percent: bool,
        positive_sign: u8,
    },
}

impl<'a> NumericField<'a> {
    fn parse(specification: &'a str) -> Option<Self> {
        let unsigned = specification.strip_prefix('#').unwrap_or(specification);
        if let Some(digits) = unsigned.strip_suffix(['x', 'X'])
            && digits.bytes().all(|b| b.is_ascii_digit())
            && let Some(width) = if digits.is_empty() {
                Some(0)
            } else {
                digits.parse().ok()
            }
            && width <= 1000
        {
            return Some(Self::Hex {
                width,
                zero: digits.starts_with('0'),
                upper: specification.ends_with('X'),
                prefix: specification.starts_with('#'),
            });
        }
        let sign = specification.strip_suffix('d').unwrap_or(specification);
        if matches!(sign, "" | "-" | "+" | " ") {
            return Some(Self::Decimal(sign));
        }
        let (positive_sign, unsigned) = match specification.as_bytes().first() {
            Some(&sign @ (b'+' | b' ')) => (sign, &specification[1..]),
            Some(b'-') => (0, &specification[1..]),
            _ => (0, specification),
        };
        let (precision, percent) = numeric_format(unsigned)?;
        Some(Self::Float {
            precision,
            percent,
            positive_sign,
        })
    }
}

fn numeric_format(specification: &str) -> Option<(u32, bool)> {
    let (prefix, percent) = if let Some(prefix) = specification.strip_suffix('f') {
        (prefix, false)
    } else {
        (specification.strip_suffix('%')?, true)
    };
    let precision = if prefix.is_empty() {
        6
    } else {
        let digits = prefix.strip_prefix('.')?;
        if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
            return None;
        }
        digits.parse::<u32>().ok()?
    };
    (precision <= 1000).then_some((precision, percent))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decimal_join_requires_an_unfiltered_direct_byte_conversion() {
        for (items, plain_native, fused) in [
            ("str(b) for b in data", false, true),
            ("str(b) for b in data", true, false),
            ("str(b) for b in data[::-1]", false, true),
            ("map(str, data[i:-1])", false, false),
            ("str(b + 1) for b in data", false, false),
            ("str(b) for b in data if b", false, false),
            ("str(i) for b in data", false, false),
            ("str(b) for b in data for j in data", false, false),
        ] {
            let src =
                format!("def render(data: bytes, i: int) -> str:\n    return ', '.join({items})\n");
            let opts = crate::CompileOptions {
                plain_native,
                ..Default::default()
            };
            let llvm = crate::compile(&src, &opts).unwrap();
            assert_eq!(
                llvm.contains("call ptr @imre_join_decimal_bytes_slice("),
                fused,
                "{items}"
            );
        }
    }

    #[test]
    fn decimal_join_borrows_only_contiguous_slices() {
        for ty in ["bytes", "bytearray"] {
            for (item, bounds, copied) in [
                ("str(b)", "i:-1", false),
                ("f'{b}'", "i:-1", false),
                ("str(cast(int, b))", "i:-1", false),
                ("str(b)", ":i:1", false),
                ("str(b)", "::i", true),
                ("str(b)", "::-1", true),
            ] {
                let src = format!(
                    "from typing import cast\n\ndef render(data: {ty}, i: int) -> str:\n    return ', '.join({item} for b in data[{bounds}])\n"
                );
                let llvm = crate::compile(&src, &Default::default()).unwrap();
                assert!(llvm.contains(&format!("call ptr @imre_join_decimal_{ty}_slice(")));
                assert_eq!(
                    llvm.contains(&format!("call ptr @imre_{ty}_slice(")),
                    copied,
                    "{src}"
                );
            }
        }
    }

    #[test]
    fn repeat_join_only_for_an_invariant_string_and_bounded_count() {
        let source = "def fill(x: str, s: str, n: int) -> str:\n    return ''.join([x for i in range(0, len(s))])\n";
        for (src, plain_native, repeated) in [
            (source.to_owned(), false, true),
            (source.to_owned(), true, false),
            (source.replace("0, ", ""), false, true),
            (source.replace("len(s)", "n"), false, false),
            (source.replace("[x ", "[str(i) "), false, false),
            (source.replace("))]", ")) if i]"), false, false),
            (source.replace("''.join", "':'.join"), false, false),
            (source.replace("0, ", "1, "), false, false),
        ] {
            let opts = crate::CompileOptions {
                plain_native,
                ..Default::default()
            };
            let llvm = crate::compile(&src, &opts).unwrap();
            assert_eq!(
                llvm.contains("call ptr @imre_str_repeat("),
                repeated,
                "{src}"
            );
            if repeated {
                assert!(!llvm.contains("call ptr @imre_str_join("));
            }
        }
    }

    #[test]
    fn sorted_accepts_the_bound_binary_stream() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("main.py");
        std::fs::write(
            &path,
            r#"from io import BytesIO
from typing import BinaryIO

def key(stream: BinaryIO) -> int:
    return len(stream.read())

for stream in sorted((BytesIO(data) for data in [b'ab', b'c']), key=key, reverse=True):
    print(stream.tell())
"#,
        )
        .unwrap();
        crate::check_file(&path, None).unwrap();
    }

    #[test]
    fn numeric_formats_are_literal_and_bounded() {
        for (text, expected) in [
            ("f", (6, false)),
            ("%", (6, true)),
            (".0f", (0, false)),
            (".2%", (2, true)),
            (".1000f", (1000, false)),
        ] {
            assert_eq!(numeric_format(text), Some(expected));
        }
        for text in [
            ".1001f",
            ".f",
            ".-1f",
            ".٢f",
            "2f",
            ".2g",
            ".999999999999999999999f",
        ] {
            assert_eq!(numeric_format(text), None);
        }
    }
}
