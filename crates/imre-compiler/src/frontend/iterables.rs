//! Concrete eager consumers share ordinary iteration and own all private roots.

use super::*;
use expansions::ExpansionSource;

impl Checker<'_> {
    /// Consume a sealed map only when the assignment cannot retain its iterator.
    /// Fixed-arity unpacking pulls one extra item to distinguish exact arity; it
    /// must not convert the remainder after finding that extra item.
    pub(super) fn mapped_unpack(
        &mut self,
        expression: ast::Expr<'_>,
        limit: Option<usize>,
        target: ast::Expr<'_>,
    ) -> Result<Option<(Expr, unpacking::Row)>, String> {
        let Some(call) = expression.as_call_expr() else {
            return Ok(None);
        };
        if !matches!(
            self.bound_callback_pipeline(call),
            Some(pipelines::CallbackPipeline::MapBuiltin { converter, .. })
                if converter.id() == "int"
        ) {
            return Ok(None);
        }
        let (source, mapped) = self.consumer_source(expression, None)?;
        let source = match source {
            ExpansionSource::Value(value)
            | ExpansionSource::Iteration(Iteration::Container {
                iterable: value,
                items: false,
            }) => value,
            _ => return Err(self.unsupported_builtin("map", &call)),
        };
        if !matches!(
            source.ty,
            Type::ListInt | Type::List(_) | Type::Str | Type::Bytes
        ) {
            return Err(self.unsupported_builtin("map", &call));
        }
        if !self.graph.plain_native
            && matches!(limit, Some(1..=8))
            && matches!(source.kind, ExprKind::Builtin(Builtin::Split, _))
        {
            return Ok(Some((source, unpacking::Row::MappedSplit)));
        }
        let input = self.iteration_value(source, false, &mapped.unwrap_or(expression))?;
        let (body, result) =
            self.collect_list_body(input, Type::Int, &call, |checker, result, item| {
                let site = checker.fixed_origin(target.range(), None);
                let item = checker.consumer_int(item, &call, Some(Box::new(site)))?;
                let mut element = Some(Type::Int);
                let mut body =
                    checker.expansion_insert(result, &mut element, item, false, &call)?;
                if let Some(limit) = limit {
                    let length = Expr {
                        ty: Type::Int,
                        kind: ExprKind::Builtin(Builtin::Len, vec![checker.local(result)]),
                    };
                    body.push(Statement::If(
                        Expr {
                            ty: Type::Bool,
                            kind: ExprKind::Compare(
                                vec![length, Expr::integer(limit)],
                                vec![Compare::Greater.operator()],
                            ),
                        },
                        vec![Statement::Break],
                        Vec::new(),
                    ));
                }
                Ok(body)
            })?;
        Ok(Some((
            Expr::scope(body, self.local(result), vec![result]),
            unpacking::Row::Mapped,
        )))
    }

    pub(super) fn list_call(
        &mut self,
        call: ast::ExprCall<'_>,
        element: Option<Type>,
    ) -> Result<Expr, String> {
        if self
            .group_list
            .as_ref()
            .is_some_and(|(site, _)| *site == call.range())
        {
            return Ok(*self.group_list.take().unwrap().1);
        }
        self.reject_builtin_keywords(call)?;
        let Some([source]) = call.arguments().args().as_array() else {
            if call.arguments().args().is_empty() {
                return Ok(Expr {
                    ty: self.types.list(element.unwrap_or(Type::Int)),
                    kind: ExprKind::List(Vec::new()),
                });
            }
            return Err(error(
                self.source,
                &call,
                "list accepts zero or one positional iterable",
            ));
        };
        let call_input = source.as_call_expr();
        let binding = call_input.and_then(|call| self.resolve(call.func()));
        if let Some(view) = call_input
            && let ast::ExprKind::Attribute(method) = view.func().classify()
            && method.attr().as_str() == "keys"
            && binding.is_none()
        {
            // The same non-escaping view as a key union, exhausted immediately.
            let (value, _) = self.union_operand(source)?;
            let input = self.iteration_value(value, false, &source)?;
            return self.collect_list(input, false, element, &call);
        }
        if let Some(scan) = call_input
            && self.is_accumulate(scan, binding)
        {
            let args = self.accumulate_args(scan)?;
            if let Some(expected) = element {
                self.expect(expected, args.element, &source)
                    .map_err(|_| self.unsupported_builtin("itertools.accumulate", &scan))?;
            }
            if !self.graph.plain_native
                && args.source.ty == Type::ListInt
                && args.function.ty == Type::None
            {
                let mut operands = vec![args.source];
                operands.extend(args.initial);
                return Ok(args.scope.finish(Expr {
                    ty: Type::ListInt,
                    kind: ExprKind::Builtin(Builtin::ListAccumulate, operands),
                }));
            }
            let input = self.prepare_accumulate(scan, args)?;
            return self.collect_list(Iteration::Prepared(input), false, element, &call);
        }
        if !self.graph.plain_native
            && element.is_none_or(|ty| ty == Type::Int)
            && let ast::ExprKind::Name(name) = source.classify()
            && let Some(&slot) = self.names.get(name.id())
            && self.types.cursor_element(self.locals[slot]) == Some(Type::Int)
        {
            let cursor = self.expr(source)?;
            return Ok(Expr {
                ty: Type::ListInt,
                kind: ExprKind::Builtin(Builtin::CollectIntCursor, vec![cursor]),
            });
        }
        if let Some(list) = self.collect_lazy_list(source, element)? {
            return Ok(list);
        }
        let (input, mapped) = self.consumer_source(source, element)?;
        match input {
            ExpansionSource::Value(iterable)
            | ExpansionSource::Iteration(Iteration::Container {
                iterable,
                items: false,
            }) if !self.graph.plain_native
                && match mapped {
                    Some(_) => iterable.ty == Type::Str && element.is_none_or(|ty| ty == Type::Int),
                    None => {
                        self.types.element(iterable.ty) == Some(Type::Str)
                            && element.is_none_or(|ty| ty == Type::Str)
                    }
                } =>
            {
                let (ty, operation) = if mapped.is_some() {
                    (
                        Type::ListInt,
                        Builtin::StringIntList(self.call_origin(call)),
                    )
                } else {
                    (self.types.list(Type::Str), Builtin::StringListCopy)
                };
                Ok(Expr {
                    ty,
                    kind: ExprKind::Builtin(operation, vec![iterable]),
                })
            }
            input => {
                let input = input.into_iteration(self, mapped.unwrap_or(source))?;
                self.collect_list(input, mapped.is_some(), element, &call)
            }
        }
    }

    /// Collect an already-evaluated iterable into a fresh list.
    pub(super) fn collect_list(
        &mut self,
        input: Iteration,
        convert: bool,
        element: Option<Type>,
        call: &impl Ranged,
    ) -> Result<Expr, String> {
        self.collect_list_with(input, element, call, |checker, value| {
            checker.consumer_value(value, convert, call)
        })
    }

    /// Keep the partial list rooted while pulling and converting its elements.
    pub(super) fn collect_list_with(
        &mut self,
        input: Iteration,
        mut element: Option<Type>,
        call: &impl Ranged,
        mut convert: impl FnMut(&mut Self, Expr) -> Result<Expr, String>,
    ) -> Result<Expr, String> {
        let (body, result) = self.collect_list_body(
            input,
            element.unwrap_or(Type::Int),
            call,
            |checker, result, value| {
                let value = convert(checker, value)?;
                checker.expansion_insert(result, &mut element, value, false, call)
            },
        )?;
        Ok(Expr::scope(body, self.local(result), vec![result]))
    }

    /// Materialize rows in a fresh list. The consumer selects how each bound row is stored.
    pub(super) fn collect_list_body(
        &mut self,
        input: Iteration,
        element: Type,
        call: &impl Ranged,
        mut insert: impl FnMut(&mut Self, usize, Expr) -> Result<Vec<Statement>, String>,
    ) -> Result<(Vec<Statement>, usize), String> {
        let result = self.hidden(self.types.list(element));
        let mut body =
            self.expand_items(input, call, |checker, value| insert(checker, result, value))?;
        let ty = self.locals[result];
        body.insert(
            0,
            Statement::Assign(
                result,
                Expr {
                    ty,
                    kind: ExprKind::List(Vec::new()),
                },
            ),
        );
        Ok((body, result))
    }

    /// Both `list(source)` and `[*source]` immediately exhaust the iterable.
    pub(super) fn collect_lazy_list(
        &mut self,
        source: ast::Expr<'_>,
        element: Option<Type>,
    ) -> Result<Option<Expr>, String> {
        if let ast::ExprKind::Generator(generator) = source.classify()
            && !self.graph.plain_native
        {
            return self.string_list_filter(
                &imre_ast::comprehension::Plan::generator(generator),
                element,
                None,
            );
        }
        let Some(call) = source
            .as_call_expr()
            .filter(|call| self.resolve(call.func()) == Some(Binding::Intrinsic(Intrinsic::Ndiff)))
        else {
            return Ok(None);
        };
        self.reject_builtin_keywords(call)?;
        let Some([before, after]) = call.arguments().args().as_array() else {
            return Err(error(
                self.source,
                &call,
                "ndiff requires two string sequences",
            ));
        };
        let ty = self.types.list(Type::Str);
        let mut lines = |source: ast::Expr<'_>| -> Result<Expr, String> {
            let mut value = self.expr_expected(source, Type::StringIterable)?;
            if let ExprKind::Builtin(Builtin::UnionInject, args) = &mut value.kind
                && args[0].ty == ty
            {
                return Ok(args.remove(0));
            }
            Ok(Expr {
                ty,
                kind: ExprKind::Builtin(Builtin::StringIterationList, vec![value]),
            })
        };
        let before = lines(before)?;
        let after = lines(after)?;
        if let Some(element) = element {
            self.expect(element, Type::Str, &source)?;
        }
        Ok(Some(Expr {
            ty,
            kind: ExprKind::Builtin(Builtin::Ndiff, vec![before, after]),
        }))
    }

    /// `map` acquires its source iterator before `start` is evaluated, but
    /// conversion is lazy. Ordinary `sum` acquires its iterator afterward.
    pub(super) fn sum_call(&mut self, call: ast::ExprCall<'_>) -> Result<Expr, String> {
        self.native_sum(call).map_err(|error| {
            // Only explain a type mismatch owned by sum. Errors in a nested
            // expression such as sum([f(wrong)]) keep their original context.
            let item = match call.arguments().args().first() {
                items0 if let Some(ast::ExprKind::List(list)) = items0.map(|node|node.classify()) => list.elts().iter().any(|item| error.is_storage_mismatch(&item)),
                _ => false,
            };
            if item || error.is_storage_mismatch(&call) {
                error.map_message(|message| format!("{message}. This form of sum requires integers. Use a loop for other element types"))
            } else {
                error
            }
        })
    }

    fn native_sum(&mut self, call: ast::ExprCall<'_>) -> Result<Expr, String> {
        if !(1..=2).contains(&call.arguments().args().len())
            || call.arguments().keywords().len() > 1
            || call
                .arguments()
                .keywords()
                .iter()
                .any(|keyword| keyword.arg().as_ref().map(|name| name.as_str()) != Some("start"))
            || (call.arguments().args().len() == 2 && !call.arguments().keywords().is_empty())
        {
            return Err(error(
                self.source,
                &call,
                "sum accepts one iterable and an optional start",
            ));
        }
        let source = &call.arguments().args().at(0);
        if !self.graph.plain_native
            && call.arguments().args().len() == 1
            && call.arguments().keywords().is_empty()
            && let ast::ExprKind::Generator(generator) = source.classify()
            && let Some(sum) = self.ascii_character_sum(generator)?
        {
            return Ok(sum);
        }
        let mut method_input = None;
        if let ast::ExprKind::Call(view) = source.classify()
            && self.resolve(view.func()).is_none()
            && let ast::ExprKind::Attribute(method) = view.func().classify()
            && method.attr().as_str() == "values"
            && self.class_reference(method.value()).is_none()
        {
            let receiver = self.expr(method.value())?;
            if receiver.ty == Type::Unrepresented {
                return Err(self.unsupported_call(call));
            }
            if view.arguments().is_empty()
                && self
                    .types
                    .mapping(receiver.ty)
                    .is_some_and(|(_, value)| value == Type::Int)
            {
                let start = self
                    .integer_fold_start(call)?
                    .unwrap_or_else(|| Expr::integer("0"));
                return Ok(Expr {
                    ty: Type::Int,
                    kind: ExprKind::Builtin(Builtin::DictSumValues, vec![receiver, start]),
                });
            }
            // A first-party values method still produces its usual iterable.
            // Use the already checked receiver, including any walrus bindings.
            method_input = Some(if view.arguments().is_empty() {
                let (Type::Class(class) | Type::StrEnum(class)) = receiver.ty else {
                    return Err(error(
                        self.source,
                        &view,
                        "sum of values requires an integer-valued mapping or method returning an integer iterable",
                    ));
                };
                let iterable = self.iteration_method_call(view, method, class, receiver)?;
                self.iteration_value(iterable, false, &view)?
            } else {
                self.mapping_values_iteration(view, method, receiver)?
            });
        }
        if !self.graph.plain_native
            && let ast::ExprKind::ListComp(display) = source.classify()
        {
            // The exact integer reduction preserves the order of the eager comprehension.
            let plan = imre_ast::comprehension::Plan::new(
                display.generators(),
                imre_ast::comprehension::Output::List(display.elt()),
            );
            let subtotal =
                self.comprehension_display(&plan, comprehensions::Collector::IntegerSum, None)?;
            let start = self.integer_fold_start(call)?;
            return Ok(add_start(subtotal, start));
        }
        let infer_elements = matches!(
            source.classify(),
            ast::ExprKind::Generator(_) | ast::ExprKind::Tuple(_)
        ) || matches!(source.classify(), ast::ExprKind::List(items) if !items.elts().is_empty());
        let mut zip_sum = None;
        let (input, convert) = if let Some(input) = method_input {
            (input, false)
        } else if let ast::ExprKind::Generator(generator) = source.classify()
            && self.zip_sum_rhs == Some(call.range())
        {
            let input = self.generator_input(generator, None, Some(&mut zip_sum), None)?;
            (Iteration::Prepared(input), false)
        } else {
            self.consumer_input(*source, (!infer_elements).then_some(Type::Int))?
        };
        let start = self.integer_fold_start(call)?;
        let iterable = match input {
            Iteration::Container {
                iterable,
                items: false,
            } if !convert && iterable.ty == Type::ListInt => iterable,
            Iteration::Container {
                iterable,
                items: false,
            } if !convert
                && start.is_none()
                && matches!(iterable.ty, Type::List(_))
                && matches!(
                    self.types.element(iterable.ty),
                    Some(Type::Float | Type::ObjectValue)
                ) =>
            {
                // A runtime length of zero produces 0, not 0.0. Only a
                // statically nonempty exact float list has one result layout.
                let exact = self.types.element(iterable.ty) == Some(Type::Float)
                    && iterable.is_nonempty_list_literal();
                return Ok(Expr {
                    ty: if exact {
                        Type::Float
                    } else {
                        Type::ObjectValue
                    },
                    kind: ExprKind::Builtin(Builtin::NumberListSum, vec![iterable]),
                });
            }
            input => {
                let result = self.hidden(Type::Int);
                if let Some(sum) = zip_sum {
                    self.zip_sums.insert(result, sum);
                }
                let start = start.unwrap_or_else(|| Expr::integer("0"));
                return self.integer_fold(call, input, start, result, convert, Binary::Add);
            }
        };
        if !self.graph.plain_native
            && let ExprKind::Builtin(Builtin::Slice, arguments) = iterable.kind
        {
            // Capture the slice's numeric snapshot before evaluating
            // `start`, which may mutate or replace the original list.
            // Exact integer addition has no observable intermediate work.
            let subtotal = Expr {
                ty: Type::Int,
                kind: ExprKind::Builtin(Builtin::ListSliceSum, arguments),
            };
            return Ok(add_start(subtotal, start));
        }
        // Evaluate both arguments before borrowing the list: `start` may
        // mutate the source through an alias. Exact integer addition has
        // no callbacks or recoverable errors during the reduction.
        let mut operands = vec![iterable];
        operands.extend(start);
        let value = Expr {
            ty: Type::Int,
            kind: ExprKind::Builtin(Builtin::ListSum, operands),
        };
        Ok(value)
    }

    /// An immediate reducer can consume the checked fields of a homogeneous
    /// tuple literal as a private list. Evaluation order stays unchanged.
    pub(super) fn reduction_operand(&mut self, operand: ast::Expr<'_>) -> Result<Expr, String> {
        let mut value = self.expr(operand)?;
        if let ExprKind::Tuple(items) = &mut value.kind {
            let element = items.first().map_or(Type::Int, |v| v.ty);
            if matches!(element, Type::Int | Type::Float | Type::Str)
                && items.iter().all(|v| v.ty == element)
            {
                value.ty = self.types.list(element);
                value.kind = ExprKind::List(std::mem::take(items));
            }
        }
        Ok(value)
    }

    /// Call the shared reducer when the operand storage and successful return type are known.
    pub(super) fn sumprod_call(&mut self, call: ast::ExprCall<'_>) -> Result<Expr, String> {
        let (Some([left, right]), Some([])) = (
            call.arguments().args().as_array(),
            call.arguments().keywords().as_array(),
        ) else {
            return Err(error(
                self.source,
                &call,
                "checked math.sumprod requires two positional arguments",
            ));
        };
        let mut operands = [
            self.reduction_operand(left)?,
            self.reduction_operand(right)?,
        ];
        let ty = if operands.iter().all(|value| value.ty == Type::ListInt) {
            Type::Int
        } else {
            let floats = self.types.list(Type::Float);
            for value in &mut operands {
                if matches!(&value.kind, ExprKind::List(items) if items.is_empty()) {
                    value.ty = floats;
                }
                if value.ty != floats {
                    return Err(error(
                        self.source,
                        &call,
                        "checked math.sumprod requires matching integer or float elements in lists or tuple literals",
                    ));
                }
            }
            // A fresh nonempty literal proves a successful result is a float. Otherwise
            // the reducer can also return integer zero; preserve its concrete scalar kind.
            if operands.iter().any(Expr::is_nonempty_list_literal) {
                Type::Float
            } else {
                Type::ObjectValue
            }
        };
        Ok(Expr {
            ty,
            kind: ExprKind::Builtin(Builtin::Sumprod, Vec::from(operands)),
        })
    }

    /// Multiply in iteration order, preserving the starting type on empty input.
    pub(super) fn math_product(&mut self, call: ast::ExprCall<'_>) -> Result<Expr, String> {
        let Some([source]) = call.arguments().args().as_array() else {
            return Err(error(
                self.source,
                &call,
                "math.prod requires one positional iterable",
            ));
        };
        if call.arguments().keywords().len() > 1
            || call.arguments().keywords().first().is_some_and(|keyword| {
                keyword.arg().as_ref().map(|name| name.as_str()) != Some("start")
            })
        {
            return Err(error(
                self.source,
                &call,
                "math.prod accepts only the keyword argument start",
            ));
        }
        let (input, convert) = self.consumer_input(source, None)?;
        let start = match call.arguments().keywords().first() {
            Some(kw) => self.expr(kw.value())?,
            None => Expr::integer("1"),
        };
        let floats = !convert
            && match &input {
                Iteration::Range(_) => false,
                Iteration::Prepared(p) => self.locals[p.value] == Type::Float,
                Iteration::Container { iterable, items } => {
                    self.types.iteration_element(iterable.ty, *items) == Some(Type::Float)
                        || self
                            .types
                            .fields(iterable.ty)
                            .is_some_and(|fields| fields.contains(&Type::Float))
                }
            };
        if start.ty == Type::Float || floats {
            return self.float_product(call, input, start, convert);
        }
        self.expect(Type::Int, start.ty, &call)?;
        let result = self.hidden(Type::Int);
        self.integer_fold(call, input, start, result, convert, Binary::Multiply)
    }

    /// Evaluates the iterable and start in order, then folds each yielded value.
    fn integer_fold(
        &mut self,
        call: ast::ExprCall<'_>,
        input: Iteration,
        start: Expr,
        result: usize,
        convert: bool,
        operation: Binary,
    ) -> Result<Expr, String> {
        let tuple = match &input {
            Iteration::Container {
                iterable,
                items: false,
            } if matches!(iterable.ty, Type::Tuple(_)) => Some(iterable.ty),
            _ => None,
        };
        let accept_bool = matches!(operation, Binary::Multiply)
            || matches!(
                call.arguments().args().at(0).classify(),
                ast::ExprKind::Generator(_)
            )
            || self
                .named_generators
                .contains(call.arguments().args().at(0))
            || tuple.and_then(|ty| self.types.homogeneous_tuple_element(ty)) == Some(Type::Bool);
        let mut body = Vec::new();
        let mut clear = vec![result];
        // Fixed-tuple expansion already captures its source before running
        // `start`. A second aggregate capture would hide its projection-only
        // use from tuple scalar replacement, forcing a temporary allocation.
        let input = if tuple.is_some() {
            input
        } else {
            self.capture_consumer_input(input, &mut body, &mut clear)
        };
        let initialize = Statement::Assign(result, start);
        let after = if convert || tuple.is_some() {
            vec![initialize]
        } else {
            body.push(initialize);
            Vec::new()
        };
        body.extend(
            self.expand_items_after(input, &call, after, |checker, value| {
                let as_int = convert || (accept_bool && value.ty == Type::Bool);
                let value = checker.consumer_value(value, as_int, &call)?;
                checker.expect(Type::Int, value.ty, &call)?;
                Ok(vec![Statement::Assign(
                    result,
                    Expr {
                        ty: Type::Int,
                        kind: ExprKind::Binary(
                            operation,
                            Box::new(checker.local(result)),
                            Box::new(value),
                            None,
                        ),
                    },
                )])
            })?,
        );
        Ok(Expr {
            ty: Type::Int,
            kind: ExprKind::Scope {
                body,
                value: Box::new(self.local(result)),
                clear,
            },
        })
    }

    /// Checks the optional starting value after checking the eager first argument.
    fn integer_fold_start(&mut self, call: ast::ExprCall<'_>) -> Result<Option<Expr>, String> {
        call.arguments()
            .args()
            .get(1)
            .or_else(|| {
                call.arguments()
                    .keywords()
                    .first()
                    .map(|keyword| keyword.value())
            })
            .map(|start| self.expr_expected(start, Type::Int))
            .transpose()
    }

    /// The sealed converter has no user callback or escaping iterator object.
    /// Its input is evaluated now; each conversion stays inside the consumer.
    pub(super) fn consumer_input(
        &mut self,
        expression: ast::Expr<'_>,
        element: Option<Type>,
    ) -> Result<(Iteration, bool), String> {
        let (input, mapped) = self.consumer_source(expression, element)?;
        Ok((
            input.into_iteration(self, mapped.unwrap_or(expression))?,
            mapped.is_some(),
        ))
    }

    fn consumer_source<'e>(
        &mut self,
        expression: ast::Expr<'e>,
        element: Option<Type>,
    ) -> Result<(ExpansionSource, Option<ast::Expr<'e>>), String> {
        if let ast::ExprKind::Call(call) = expression.classify()
            && let Some(mapped) = self.bound_callback_pipeline(call)
        {
            let source = match mapped {
                pipelines::CallbackPipeline::MapBuiltin { converter, source }
                    if converter.id() == "int" =>
                {
                    source
                }
                mapped => {
                    let input = self.callback_input(
                        call,
                        element,
                        mapped,
                        pipelines::Consumption::Eager,
                        None,
                    )?;
                    self.hint_empty_iteration(&input, element);
                    return Ok((ExpansionSource::Iteration(Iteration::Prepared(input)), None));
                }
            };
            if !call.arguments().keywords().is_empty() {
                return Err(error(
                    self.source,
                    &call,
                    "map requires the builtin int converter and one concrete iterable",
                ));
            }
            let input = self.expansion_source(source, None, None)?;
            return Ok((input, Some(source)));
        }
        Ok((self.expansion_source(expression, element, None)?, None))
    }

    pub(super) fn consumer_value(
        &self,
        value: Expr,
        convert: bool,
        node: &impl Ranged,
    ) -> Result<Expr, String> {
        if !convert {
            return Ok(value);
        }
        self.consumer_int(value, node, None)
    }

    fn consumer_int(
        &self,
        value: Expr,
        node: &impl Ranged,
        origin: Option<Box<ir::FixedOrigin>>,
    ) -> Result<Expr, String> {
        if value.ty == Type::Unrepresented
            && self.missing_operation(&self.unsupported_builtin("int", node))
        {
            return Ok(Expr {
                ty: Type::Int,
                ..Expr::unrepresented()
            });
        }
        if !matches!(value.ty, Type::Int | Type::Float | Type::Bool | Type::Str) {
            return Err(error(
                self.source,
                node,
                "map(int, iterable) requires int, float, bool, or str elements",
            ));
        }
        Ok(Expr {
            ty: Type::Int,
            kind: ExprKind::Builtin(Builtin::Int(origin), vec![value]),
        })
    }

    /// Root source arguments before later consumer arguments can rebind them.
    /// Constructing a range rejects a zero step before `sum` evaluates `start`.
    pub(super) fn capture_consumer_input(
        &mut self,
        input: Iteration,
        body: &mut Vec<Statement>,
        clear: &mut Vec<usize>,
    ) -> Iteration {
        let mut capture = |value: Expr| {
            let slot = self.hidden(value.ty);
            body.push(Statement::Assign(slot, value));
            clear.push(slot);
            self.local(slot)
        };
        match input {
            Iteration::Range(args) => {
                let args = args.into_iter().map(&mut capture).collect::<Vec<_>>();
                if let [_, _, step] = args.as_slice() {
                    body.push(pipelines::check_range_step(step.clone()));
                }
                Iteration::Range(args)
            }
            Iteration::Container { iterable, items } => Iteration::Container {
                iterable: capture(iterable),
                items,
            },
            Iteration::Prepared(mut input) => {
                body.append(&mut input.evaluate);
                clear.extend(&input.clear);
                Iteration::Prepared(input)
            }
        }
    }
}

/// Eager producers finish before `start` is evaluated. Exact integer addition
/// allows the producer's subtotal to replace a private materialized container.
fn add_start(subtotal: Expr, start: Option<Expr>) -> Expr {
    let Some(start) = start else { return subtotal };
    if matches!(&start.kind, ExprKind::Int(value) if value == "0") {
        subtotal
    } else {
        Expr {
            ty: Type::Int,
            kind: ExprKind::Binary(Binary::Add, Box::new(subtotal), Box::new(start), None),
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::{CompileOptions, compile};

    #[test]
    fn numeric_sum_requires_known_nonempty_input_for_unboxed_result() {
        let source = include_str!("../../../../tests/fixtures/primitives/numeric_lists.py");
        let llvm = compile(source, &CompileOptions::default()).unwrap();
        assert!(llvm.contains("call double @imre_sum_float_list("));
        assert!(llvm.contains("call ptr @imre_sum_number_list("));
        assert!(
            crate::check(
                "def total(xs: list[float]) -> float:\n    return sum(xs)\nprint(total([]))\n"
            )
            .is_err()
        );
    }

    #[test]
    fn mapped_string_digits_use_the_bulk_list_path() {
        let llvm = compile(
            "def digits(text: str) -> list[int]:\n    return list(map(int, text))\n",
            &CompileOptions::default(),
        )
        .unwrap();
        assert_eq!(llvm.matches("call ptr @imre_str_int_list(").count(), 1);
        assert!(!llvm.contains("call ptr @imre_str_iter("));
        assert!(!llvm.contains("call i64 @imre_int_parse("));
    }

    #[test]
    fn mapped_strings_keep_requested_optional_element_storage() {
        let llvm = compile(
            "def digits(text: str) -> list[int | None]:\n    return list(map(int, text))\n",
            &CompileOptions::default(),
        )
        .unwrap();
        assert!(!llvm.contains("call ptr @imre_str_int_list("));
        assert!(llvm.contains("call ptr @imre_str_iter("));
    }

    #[test]
    fn mapped_int_unpack_uses_fixed_lowering() {
        let llvm = compile(
            "def parse(text: str) -> int:\n    first, second = map(int, text.split('-'))\n    return first + second\n",
            &CompileOptions::default(),
        )
        .unwrap();
        assert!(llvm.contains("@imre_int_parse"));
        assert!(!llvm.contains("@imre_dyn_register"));
    }

    #[test]
    fn mapped_whitespace_unpack_keeps_the_iterator_arity_check() {
        for (target, fixed) in [("a, b", true), ("a, *rest", false)] {
            let source = format!(
                "def parse(text: str) -> int:\n    {target} = map(int, text.split())\n    return a\n"
            );
            let llvm = compile(&source, &CompileOptions::default()).unwrap();
            assert_eq!(
                llvm.contains("call i64 @imre_str_unpack_mapped_ints("),
                fixed
            );
            assert_eq!(
                llvm.contains("call ptr @imre_str_split_whitespace("),
                !fixed
            );
        }
    }
}
