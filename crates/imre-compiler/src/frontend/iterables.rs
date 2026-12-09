//! Concrete eager consumers share ordinary iteration and own all private roots.

use super::*;
use expansions::ExpansionSource;

/// Why a sum of floats without a float start is refused outside the places
/// where an empty container's integer 0 reads as 0.0.
pub(super) const FLOAT_SUM_CONTEXT: &str = "sum of floats is the integer 0 in CPython when the container is empty; give a float start, as in sum(values, 0.0), or use the sum as an operand of /, of + - * or a comparison with a float, or inside float()";

impl Checker<'_> {
    /// Consume a sealed map only when the assignment cannot retain its iterator.
    /// Fixed-arity unpacking pulls one extra item to distinguish exact arity; it
    /// must not convert the remainder after finding that extra item.
    pub(super) fn mapped_unpack(
        &mut self,
        expression: &ast::Expr,
        limit: Option<usize>,
    ) -> Result<Option<Expr>, String> {
        let Some(call) = expression.as_call_expr() else {
            return Ok(None);
        };
        if self.registered.is_some()
            || !matches!(
                self.bound_callback_pipeline(call),
                Some(pipelines::CallbackPipeline::MapBuiltin { converter, .. })
                    if converter.id == "int"
            )
        {
            return Ok(None);
        }
        let (source, mapped) = self.consumer_source(expression, None)?;
        let source = match source {
            ExpansionSource::Value(value)
            | ExpansionSource::Iteration(Iteration::Container {
                iterable: value,
                items: false,
            }) => value,
            _ => return Err(self.scoped_builtin_error("map", call)),
        };
        if !matches!(
            source.ty,
            Type::ListInt | Type::List(_) | Type::Str | Type::Bytes
        ) {
            return Err(self.scoped_builtin_error("map", call));
        }
        let input = self.iteration_value(source, false, mapped.unwrap_or(expression))?;
        let (body, result) =
            self.collect_list_body(input, Type::Int, call, |checker, result, item| {
                let item = checker.consumer_value(item, true, call)?;
                let mut element = Some(Type::Int);
                let mut body = checker.expansion_insert(result, &mut element, item, false, call)?;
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
                        vec![Statement::Break(None)],
                        Vec::new(),
                    ));
                }
                Ok(body)
            })?;
        Ok(Some(Expr::scope(body, self.local(result), vec![result])))
    }

    pub(super) fn list_call(
        &mut self,
        call: &ast::ExprCall,
        element: Option<Type>,
    ) -> Result<Expr, String> {
        self.reject_builtin_keywords(call)?;
        let [source] = call.arguments.args.as_ref() else {
            if call.arguments.args.is_empty() {
                return Ok(Expr {
                    ty: self.types.list(element.unwrap_or(Type::Int)),
                    kind: ExprKind::List(Vec::new()),
                });
            }
            return Err(error(
                self.source,
                call,
                "list accepts zero or one positional iterable",
            ));
        };
        let call_input = source.as_call_expr();
        let binding = call_input.and_then(|call| self.resolve(&call.func));
        if let Some(view) = call_input
            && let ast::Expr::Attribute(method) = &*view.func
            && method.attr.as_str() == "keys"
            && binding.is_none()
        {
            // The same non-escaping view as a key union, exhausted immediately.
            let (value, _) = self.union_operand(source)?;
            let input = self.iteration_value(value, false, source)?;
            return self.collect_list(input, false, element, call);
        }
        if let Some(scan) = call_input
            && self.is_accumulate(scan, binding)
        {
            let args = self.accumulate_args(scan)?;
            if let Some(expected) = element {
                self.expect(expected, args.element, source)
                    .map_err(|_| self.scoped_builtin_error("itertools.accumulate", scan))?;
            }
            if args.source.ty == Type::ListInt && args.function.ty == Type::None {
                let mut operands = vec![args.source];
                operands.extend(args.initial);
                return Ok(args.scope.finish(Expr {
                    ty: Type::ListInt,
                    kind: ExprKind::Builtin(Builtin::ListAccumulate, operands),
                }));
            }
            let input = self.prepare_accumulate(scan, args)?;
            return self.collect_list(Iteration::Prepared(input), false, element, call);
        }
        if element.is_none_or(|ty| ty == Type::Int)
            && let ast::Expr::Name(name) = source
            && let Some(&slot) = self.names.get(name.id.as_str())
            && self.types.cursor_element(self.locals[slot]) == Some(Type::Int)
        {
            let cursor = self.expr(source)?;
            return Ok(Expr {
                ty: Type::ListInt,
                kind: ExprKind::Builtin(Builtin::CollectIntCursor, vec![cursor]),
            });
        }
        if let Some(call) = call_input
            && binding == Some(Binding::Intrinsic(Intrinsic::Ndiff))
        {
            let diff = self.materialize_ndiff(call)?;
            if let Some(element) = element {
                self.expect(element, Type::Str, source)?;
            }
            return Ok(diff);
        }
        if let ast::Expr::Generator(generator) = source
            && let Some(filtered) = self.string_list_filter(
                &imre_ast::comprehension::Plan::generator(generator),
                element,
                None,
            )?
        {
            return Ok(filtered);
        }
        let (input, mapped) = self.consumer_source(source, element)?;
        match input {
            ExpansionSource::Value(iterable)
            | ExpansionSource::Iteration(Iteration::Container {
                iterable,
                items: false,
            }) if match mapped {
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
                    (iterable.ty, Builtin::StringListCopy)
                };
                Ok(Expr {
                    ty,
                    kind: ExprKind::Builtin(operation, vec![iterable]),
                })
            }
            input => {
                let input = input.into_iteration(self, mapped.unwrap_or(source))?;
                self.collect_list(input, mapped.is_some(), element, call)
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

    /// Materializes the default line differ where the caller immediately exhausts it.
    fn materialize_ndiff(&mut self, call: &ast::ExprCall) -> Result<Expr, String> {
        self.reject_builtin_keywords(call)?;
        let [before, after] = call.arguments.args.as_ref() else {
            return Err(error(
                self.source,
                call,
                "ndiff requires two string sequences",
            ));
        };
        let ty = self.types.list(Type::Str);
        let before = self.expr_expected(before, ty)?;
        let after = self.expr_expected(after, ty)?;
        Ok(Expr {
            ty,
            kind: ExprKind::Builtin(Builtin::Ndiff, vec![before, after]),
        })
    }

    /// `map` acquires its source iterator before `start` is evaluated, but
    /// conversion is lazy. Ordinary `sum` acquires its iterator afterward.
    pub(super) fn sum_call_site(expression: &ast::Expr) -> bool {
        matches!(expression, ast::Expr::Call(call)
            if matches!(&*call.func, ast::Expr::Name(name) if name.id.as_str() == "sum"))
    }

    /// These operands are where an empty float sum's integer 0 cannot be told from 0.0.
    pub(super) fn admit_float_sums<'e>(
        &mut self,
        operands: impl IntoIterator<Item = &'e ast::Expr>,
    ) {
        for operand in operands {
            if Self::sum_call_site(operand) {
                self.float_sum_sites.insert(operand.range());
            }
        }
    }

    /// A two-operand comparison other than membership with a `sum(...)` call on a side.
    pub(super) fn compares_a_sum(compare: &ast::ExprCompare) -> bool {
        matches!(&compare.operands[..], [left, right]
            if !matches!(compare.ops[0], ast::CmpOp::In | ast::CmpOp::NotIn)
                && (Self::sum_call_site(left) || Self::sum_call_site(right)))
    }

    /// An empty sum compares as 0 or as 0.0 alike against a float, so lower the
    /// comparison with its sums admitted and then require the float on the other side.
    pub(super) fn float_sum_comparison(
        &mut self,
        expression: &ast::Expr,
        compare: &ast::ExprCompare,
    ) -> Result<Expr, String> {
        let [left, right] = &compare.operands[..] else {
            unreachable!("checked by compares_a_sum")
        };
        self.admit_float_sums([left, right]);
        self.float_sum_comparison = true;
        let value = self.expr(expression);
        self.float_sum_comparison = false;
        let value = value?;
        if let ExprKind::Compare(values, _) = &value.kind
            && let [lowered_left, lowered_right] = values.as_slice()
        {
            self.float_sum_operands(left, lowered_left, right, lowered_right)?;
        } else if [left, right]
            .iter()
            .any(|operand| self.float_sums_taken.contains(&operand.range()))
        {
            return Err(error(self.source, expression, FLOAT_SUM_CONTEXT));
        }
        Ok(value)
    }

    /// A float sum that relied on its place in `+`, `-`, `*` or a comparison
    /// needs a float on the other side, and not another such sum.
    pub(super) fn float_sum_operands(
        &self,
        left_node: &ast::Expr,
        left: &Expr,
        right_node: &ast::Expr,
        right: &Expr,
    ) -> Result<(), String> {
        let taken = |node: &ast::Expr| self.float_sums_taken.contains(&node.range());
        for (node, other_node, other) in [
            (left_node, right_node, right),
            (right_node, left_node, left),
        ] {
            if taken(node) && (other.ty != Type::Float || taken(other_node)) {
                return Err(error(self.source, node, FLOAT_SUM_CONTEXT));
            }
        }
        Ok(())
    }

    /// The declared type of a local, or of a member of a local container, read
    /// without lowering anything.
    fn stored_type(&self, expression: &ast::Expr) -> Option<Type> {
        match expression {
            ast::Expr::Name(name) => self
                .names
                .get(name.id.as_str())
                .map(|&slot| self.locals[slot]),
            ast::Expr::Subscript(subscript)
                if !matches!(&*subscript.slice, ast::Expr::Slice(_)) =>
            {
                let container = self.stored_type(&subscript.value)?;
                self.types
                    .mapping(container)
                    .map(|(_, value)| value)
                    .or_else(|| self.types.element(container))
            }
            _ => None,
        }
    }

    /// `sum` of a stored container of floats, with the compensated summation of
    /// CPython 3.12 and later. CPython's sum of an empty one is the integer 0, so
    /// the call needs a float start or a place where that zero reads as 0.0.
    fn float_sum(&mut self, call: &ast::ExprCall) -> Result<Option<Expr>, String> {
        let source = &call.arguments.args[0];
        if self.registered.is_some()
            || !self.unshadowed_builtin(&call.func, "sum")
            || self
                .stored_type(source)
                .and_then(|ty| self.types.element(ty))
                != Some(Type::Float)
        {
            return Ok(None);
        }
        let iterable = self.expr(source)?;
        if self.types.element(iterable.ty) != Some(Type::Float) {
            return Err(error(
                self.source,
                source,
                "sum of floats requires a container of floats",
            ));
        }
        let float = |kind: ExprKind| Expr {
            ty: Type::Float,
            kind,
        };
        let binary = |op: Binary, left: Expr, right: Expr| Expr {
            ty: Type::Float,
            kind: ExprKind::Binary(op, Box::new(left), Box::new(right)),
        };
        let magnitude = |value: Expr| Expr {
            ty: Type::Float,
            kind: ExprKind::Builtin(Builtin::Abs, vec![value]),
        };
        let held = self.hidden(iterable.ty);
        let total = self.hidden(Type::Float);
        let lost = self.hidden(Type::Float);
        let member = self.hidden(Type::Float);
        let next = self.hidden(Type::Float);
        let mut body = vec![Statement::Assign(held, iterable)];
        let start = call.arguments.args.get(1).or_else(|| {
            call.arguments
                .keywords
                .first()
                .map(|keyword| &keyword.value)
        });
        let start = match start {
            Some(node) => {
                let start = self.expr(node)?;
                if start.ty != Type::Float {
                    return Err(error(
                        self.source,
                        node,
                        "sum of floats takes a float start; CPython returns an int start unchanged for an empty container",
                    ));
                }
                start
            }
            None if self.float_sum_sites.contains(&call.range()) => {
                self.float_sums_taken.insert(call.range());
                float(ExprKind::Float(0.0))
            }
            None => return Err(error(self.source, call, FLOAT_SUM_CONTEXT)),
        };
        body.push(Statement::Assign(total, start));
        body.push(Statement::Assign(lost, float(ExprKind::Float(0.0))));
        let input = self.iteration_value(self.local(held), false, source)?;
        body.extend(self.expand_items(input, call, |checker, item| {
            let (total_value, lost_value, member_value, next_value) = (
                checker.local(total),
                checker.local(lost),
                checker.local(member),
                checker.local(next),
            );
            // Neumaier's variant of Kahan summation: the low part lost by each
            // addition is recovered from whichever operand is larger.
            let recovered = |large: Expr, small: Expr| {
                binary(
                    Binary::Add,
                    lost_value.clone(),
                    binary(
                        Binary::Add,
                        binary(Binary::Subtract, large, next_value.clone()),
                        small,
                    ),
                )
            };
            Ok(vec![
                Statement::Assign(member, item),
                Statement::Assign(
                    next,
                    binary(Binary::Add, total_value.clone(), member_value.clone()),
                ),
                Statement::If(
                    pipelines::compare(
                        Compare::GreaterEqual,
                        magnitude(total_value.clone()),
                        magnitude(member_value.clone()),
                    ),
                    vec![Statement::Assign(
                        lost,
                        recovered(total_value.clone(), member_value.clone()),
                    )],
                    vec![Statement::Assign(
                        lost,
                        recovered(member_value.clone(), total_value.clone()),
                    )],
                ),
                Statement::Assign(total, next_value.clone()),
            ])
        })?);
        // An infinite or NaN correction would turn an overflowed total into NaN.
        let zero = float(ExprKind::Float(0.0));
        body.push(Statement::If(
            pipelines::compare(Compare::NotEqual, self.local(lost), zero.clone()),
            vec![Statement::If(
                pipelines::compare(
                    Compare::Equal,
                    binary(Binary::Subtract, self.local(lost), self.local(lost)),
                    zero,
                ),
                vec![Statement::Assign(
                    total,
                    binary(Binary::Add, self.local(total), self.local(lost)),
                )],
                Vec::new(),
            )],
            Vec::new(),
        ));
        Ok(Some(Expr {
            ty: Type::Float,
            kind: ExprKind::Scope {
                body,
                value: Box::new(self.local(total)),
                clear: vec![next, member, lost, total, held],
            },
        }))
    }

    pub(super) fn sum_call(&mut self, call: &ast::ExprCall) -> Result<Expr, String> {
        if !(1..=2).contains(&call.arguments.args.len())
            || call.arguments.keywords.len() > 1
            || call
                .arguments
                .keywords
                .iter()
                .any(|keyword| keyword.arg.as_ref().map(|name| name.as_str()) != Some("start"))
            || (call.arguments.args.len() == 2 && !call.arguments.keywords.is_empty())
        {
            return Err(error(
                self.source,
                call,
                "sum requires an integer iterable and an optional integer start",
            ));
        }
        if let Some(sum) = self.float_sum(call)? {
            return Ok(sum);
        }
        let source = &call.arguments.args[0];
        let mut method_input = None;
        if let ast::Expr::Call(view) = source
            && self.resolve(&view.func).is_none()
            && let ast::Expr::Attribute(method) = &*view.func
            && method.attr.as_str() == "values"
            && self.class_reference(&method.value).is_none()
        {
            let receiver = self.expr(&method.value)?;
            if receiver.ty == Type::PythonObject {
                let iterable = self.call_on(view, Some(receiver))?;
                return self.bind_registered_builtin_call(call, "sum", vec![iterable]);
            }
            if view.arguments.is_empty()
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
            method_input = Some(if view.arguments.is_empty() {
                let (Type::Class(class) | Type::StrEnum(class)) = receiver.ty else {
                    return Err(error(
                        self.source,
                        view,
                        "sum of values requires an integer-valued mapping or method returning an integer iterable",
                    ));
                };
                let iterable = self.iteration_method_call(view, method, class, receiver)?;
                self.iteration_value(iterable, false, view)?
            } else {
                self.mapping_values_iteration(view, method, receiver)?
            });
        }
        if let ast::Expr::ListComp(display) = source {
            // The exact integer reduction preserves the order of the eager comprehension.
            let plan = imre_ast::comprehension::Plan::new(
                &display.generators,
                imre_ast::comprehension::Output::List(&display.elt),
            );
            let subtotal =
                self.comprehension_display(&plan, comprehensions::Collector::IntegerSum)?;
            let start = self.integer_fold_start(call)?;
            return Ok(add_start(subtotal, start));
        }
        let generator = matches!(source, ast::Expr::Generator(_));
        let mut zip_sum = None;
        let (input, convert) = if let Some(input) = method_input {
            (input, false)
        } else if let ast::Expr::Generator(generator) = source
            && self.zip_sum_rhs == Some(call.range())
        {
            let input = self.generator_input(generator, None, Some(&mut zip_sum), None)?;
            (Iteration::Prepared(input), false)
        } else {
            self.consumer_input(source, (!generator).then_some(Type::Int))?
        };
        let start = self.integer_fold_start(call)?;
        let iterable = match input {
            Iteration::Container {
                iterable,
                items: false,
            } if !convert && iterable.ty == Type::ListInt => iterable,
            input => {
                let result = self.hidden(Type::Int);
                if let Some(sum) = zip_sum {
                    self.zip_sums.insert(result, sum);
                }
                let start = start.unwrap_or_else(|| Expr::integer("0"));
                return self.integer_fold(call, input, start, result, convert, Binary::Add);
            }
        };
        if let ExprKind::Builtin(Builtin::Slice, arguments) = iterable.kind {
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
        if self
            .fixed_sites
            .as_ref()
            .is_some_and(|sites| sites.has_written_operands(call))
        {
            self.record_named_call(call, &value);
        }
        Ok(value)
    }

    /// Call the shared reducer when the operand storage and successful return type are known.
    pub(super) fn sumprod_call(&mut self, call: &ast::ExprCall) -> Result<Expr, String> {
        let ([left, right], []) = (
            call.arguments.args.as_ref(),
            call.arguments.keywords.as_ref(),
        ) else {
            return Err(error(
                self.source,
                call,
                "checked math.sumprod requires two positional arguments",
            ));
        };
        let mut operands = [self.expr(left)?, self.expr(right)?];
        for value in &mut operands {
            // A literal tuple's fields are already checked in evaluation order. The reducer
            // consumes these private values immediately, so no tuple identity is observable.
            if let ExprKind::Tuple(items) = &mut value.kind
                && let Some(element) = [Type::Int, Type::Float]
                    .into_iter()
                    .find(|ty| items.iter().all(|item| item.ty == *ty))
            {
                value.ty = self.types.list(element);
                value.kind = ExprKind::List(std::mem::take(items));
            }
        }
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
                        call,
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

    /// Lowers `math.prod` over exact integers without materializing the source.
    pub(super) fn integer_product(&mut self, call: &ast::ExprCall) -> Result<Expr, String> {
        let [source] = call.arguments.args.as_ref() else {
            return Err(error(
                self.source,
                call,
                "math.prod requires one positional iterable",
            ));
        };
        if call.arguments.keywords.len() > 1
            || call.arguments.keywords.first().is_some_and(|keyword| {
                keyword.arg.as_ref().map(|name| name.as_str()) != Some("start")
            })
        {
            return Err(error(
                self.source,
                call,
                "math.prod accepts only the keyword argument start",
            ));
        }
        let (input, convert) = self.consumer_input(source, None)?;
        let start = self
            .integer_fold_start(call)?
            .unwrap_or_else(|| Expr::integer("1"));
        let result = self.hidden(Type::Int);
        self.integer_fold(call, input, start, result, convert, Binary::Multiply)
    }

    /// Evaluates the iterable and start in order, then folds each yielded value.
    fn integer_fold(
        &mut self,
        call: &ast::ExprCall,
        input: Iteration,
        start: Expr,
        result: usize,
        convert: bool,
        operation: Binary,
    ) -> Result<Expr, String> {
        let accept_bool = matches!(operation, Binary::Multiply)
            || matches!(call.arguments.args[0], ast::Expr::Generator(_));
        let mut body = Vec::new();
        let mut clear = vec![result];
        let fixed_tuple = matches!(
            &input,
            Iteration::Container {
                iterable,
                items: false,
            } if matches!(iterable.ty, Type::Tuple(_))
        );
        // Fixed-tuple expansion already captures its source before running
        // `start`. A second aggregate capture would hide its projection-only
        // use from tuple scalar replacement, forcing a temporary allocation.
        let input = if fixed_tuple {
            input
        } else {
            self.capture_consumer_input(input, &mut body, &mut clear)
        };
        let initialize = Statement::Assign(result, start);
        let after = if convert || fixed_tuple {
            vec![initialize]
        } else {
            body.push(initialize);
            Vec::new()
        };
        body.extend(
            self.expand_items_after(input, call, after, |checker, value| {
                let as_int = convert || (accept_bool && value.ty == Type::Bool);
                let value = checker.consumer_value(value, as_int, call)?;
                checker.expect(Type::Int, value.ty, call)?;
                Ok(vec![Statement::Assign(
                    result,
                    Expr {
                        ty: Type::Int,
                        kind: ExprKind::Binary(
                            operation,
                            Box::new(checker.local(result)),
                            Box::new(value),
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
    fn integer_fold_start(&mut self, call: &ast::ExprCall) -> Result<Option<Expr>, String> {
        call.arguments
            .args
            .get(1)
            .or_else(|| {
                call.arguments
                    .keywords
                    .first()
                    .map(|keyword| &keyword.value)
            })
            .map(|start| self.expr_expected(start, Type::Int))
            .transpose()
    }

    /// The sealed converter has no user callback or escaping iterator object.
    /// Its input is evaluated now; each conversion stays inside the consumer.
    fn consumer_input(
        &mut self,
        expression: &ast::Expr,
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
        expression: &'e ast::Expr,
        element: Option<Type>,
    ) -> Result<(ExpansionSource, Option<&'e ast::Expr>), String> {
        if let ast::Expr::Call(call) = expression
            && let Some(mapped) = self.bound_callback_pipeline(call)
        {
            let (callee, converter, source) = match mapped {
                pipelines::CallbackPipeline::MapBuiltin {
                    callee,
                    converter,
                    source,
                } if converter.id == "int" => (callee, converter, source),
                mapped => {
                    let input = self.callback_input(call, element, mapped, true)?;
                    self.hint_empty_iteration(&input, element);
                    return Ok((ExpansionSource::Iteration(Iteration::Prepared(input)), None));
                }
            };
            if !call.arguments.keywords.is_empty() {
                return Err(error(
                    self.source,
                    call,
                    "map requires the builtin int converter and one concrete iterable",
                ));
            }
            // This consumer keeps only the iterable. A Python call needs the loaded
            // map and converter too. Method recovery can still use its field reads.
            if self.class.is_none() || self.settled_attributes.is_none() {
                self.fixed_sites = None;
            }
            let mut input = self.expansion_source(source, None)?;
            if self.fixed_sites.is_none()
                && self.inference.is_none()
                && self.registered.is_none()
                && let Some(sites) = self.settled_attributes.as_deref_mut()
                && let ExpansionSource::Value(value) = &mut input
                && let Some(parameter) = source.as_name_expr()
                && let std::collections::hash_map::Entry::Vacant(site) = sites.entry(call.range())
                && let Some(checked) =
                    registered::values::CheckedCall::with_parameter(parameter, value, |value| {
                        let converter = registered::values::located(
                            converter.range(),
                            converter.start(),
                            registered::values::name_binding(converter.id.clone()),
                        );
                        registered::values::name_call(
                            call,
                            callee.id.as_str(),
                            vec![converter, value],
                        )
                    })
            {
                site.insert(FixedAttribute::CallValue {
                    checked: Box::new(checked),
                    placed: false,
                });
            }
            return Ok((input, Some(source)));
        }
        Ok((self.expansion_source(expression, element)?, None))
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
        if value.ty == Type::PythonObject
            && self.missing_operation(&self.scoped_builtin_error("int", node))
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
            kind: ExprKind::Builtin(Builtin::Int(None), vec![value]),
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
            kind: ExprKind::Binary(Binary::Add, Box::new(subtotal), Box::new(start)),
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::{CompileOptions, compile};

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
}
