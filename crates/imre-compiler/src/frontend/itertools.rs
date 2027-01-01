//! First-class itertools objects share the ordinary iteration and ownership ABI.

use super::*;

impl Checker<'_> {
    /// A pair of equivalent constructors may differ only by a tested
    /// optional encoding. Every operand is an assigned local and neither
    /// arm has other effects. Retain the callback's real ABI in both arms.
    pub(super) fn guarded_tokenizer(&self, branch: ast::StmtIf<'_>) -> Option<Expr> {
        let ast::ExprKind::Compare(test) = branch.test().classify() else {
            return None;
        };
        let Some([CmpOp::Is]) = test.ops().as_array() else {
            return None;
        };
        let Some([ast::ExprKind::Name(encoding), ast::ExprKind::NoneLiteral(_)]) = test
            .operands()
            .as_array()
            .map(|nodes| nodes.map(|node| node.classify()))
        else {
            return None;
        };
        let [other] = branch.elif_else_clauses().as_array()?;
        let (Some([ast::StmtKind::Assign(yes)]), Some([ast::StmtKind::Assign(no)])) = (
            branch
                .body()
                .as_array()
                .map(|nodes| nodes.map(|node| node.classify())),
            other
                .body()
                .as_array()
                .map(|nodes| nodes.map(|node| node.classify())),
        ) else {
            return None;
        };
        let (Some([ast::ExprKind::Name(left)]), Some([ast::ExprKind::Name(right)])) = (
            yes.targets()
                .as_array()
                .map(|nodes| nodes.map(|node| node.classify())),
            no.targets()
                .as_array()
                .map(|nodes| nodes.map(|node| node.classify())),
        ) else {
            return None;
        };
        if other.test().is_some() || left.id() != right.id() || self.names.contains_key(left.id()) {
            return None;
        }
        let a = yes.value().as_call_expr()?;
        let b = no.value().as_call_expr()?;
        for call in [a, b] {
            if self.resolve(call.func())
                != Some(Binding::Intrinsic(Intrinsic::Declaration(
                    "_tokenize.TokenizerIter",
                )))
            {
                return None;
            }
        }
        let (Some([ast::ExprKind::Name(reader)]), Some([ast::ExprKind::Name(also)])) = (
            a.arguments()
                .args()
                .as_array()
                .map(|nodes| nodes.map(|node| node.classify())),
            b.arguments()
                .args()
                .as_array()
                .map(|nodes| nodes.map(|node| node.classify())),
        ) else {
            return None;
        };
        let (Some([extra]), Some([codec, flag])) = (
            a.arguments().keywords().as_array(),
            b.arguments().keywords().as_array(),
        ) else {
            return None;
        };
        if reader.id() != also.id()
            || extra.arg().as_deref() != Some("extra_tokens")
            || flag.arg().as_deref() != extra.arg().as_deref()
            || codec.arg().as_deref() != Some("encoding")
            || codec.value().as_name_expr()?.id() != encoding.id()
            || flag.value().as_name_expr()?.id() != extra.value().as_name_expr()?.id()
        {
            return None;
        }
        let operand = |name: ast::ExprName<'_>| {
            let &slot = self.names.get(name.id())?;
            self.assigned.contains(&slot).then(|| self.local(slot))
        };
        let reader = operand(reader)?;
        let extra = operand(extra.value().as_name_expr()?)?;
        let encoding = operand(encoding)?;
        if ![Type::Str, Type::Bytes]
            .into_iter()
            .any(|result| reader.ty == self.types.callable(vec![], result))
            || extra.ty != Type::Bool
            || self.types.payload(encoding.ty) != Some(Type::Str)
        {
            return None;
        }
        let row = self.types.tuple(namedtuples::tokenizer_fields(self.types));
        Some(Expr {
            ty: self.types.cursor(row),
            kind: ExprKind::Builtin(Builtin::Tokenizer, vec![reader, extra, encoding]),
        })
    }

    pub(super) fn tokenizer_iter(&mut self, call: ast::ExprCall<'_>) -> Result<Expr, String> {
        // Presence of encoding changes the callback ABI. Never select the ABI
        // by inspecting a runtime result or accepting an opaque callable.
        let encoded = call
            .arguments()
            .keywords()
            .iter()
            .any(|kw| kw.arg().as_deref() == Some("encoding"));
        let returns = if encoded { Type::Bytes } else { Type::Str };
        let mut params = vec![
            ParameterKind::PositionalOnly.parameter(
                "readline",
                self.types.callable(vec![], returns),
                None,
            ),
            ParameterKind::KeywordOnly.parameter("extra_tokens", Type::Bool, None),
        ];
        if encoded {
            params.push(ParameterKind::KeywordOnly.parameter("encoding", Type::Str, None));
        }
        let args = self.arguments(call, &params, None)?;
        let row = self.types.tuple(namedtuples::tokenizer_fields(self.types));
        Ok(self.ordered_builtin(Builtin::Tokenizer, self.types.cursor(row), args))
    }

    pub(super) fn batched_cursor(&mut self, call: ast::ExprCall<'_>) -> Result<Expr, String> {
        let params = [
            ParameterKind::PositionalOrKeyword.parameter("iterable", Type::Int, None),
            ParameterKind::PositionalOrKeyword.parameter("n", Type::Int, None),
            ParameterKind::KeywordOnly.parameter("strict", Type::Bool, Some(Expr::boolean(false))),
        ];
        let mut element = None;
        let args =
            self.arguments_with(call, &params, None, |checker, index, node| match index {
                0 => {
                    let (value, ty) = checker.cursor_source(node)?;
                    element = Some(ty);
                    Ok(value)
                }
                1 => checker.integer_index(node),
                _ => checker.expr_expected(node, Type::Bool),
            })?;
        // Non-strict iteration can end with a short tuple even when n is literal.
        let row = self.types.var_tuple(element.unwrap());
        Ok(self.ordered_builtin(Builtin::Batched, self.types.cursor(row), args))
    }

    pub(super) fn repeat_cursor(&mut self, call: ast::ExprCall<'_>) -> Result<Expr, String> {
        let mut args = ir::CallArgs::positional(Vec::new());
        let mut positions = [None; 2];
        let positional = call.arguments().args().iter().enumerate();
        let keywords = call.arguments().keywords().iter().map(|kw| {
            (
                match kw.arg().as_ref().map(|name| name.as_str()) {
                    Some("object") => 0,
                    Some("times") => 1,
                    _ => 2,
                },
                kw.value(),
            )
        });
        for (index, expression) in positional.chain(keywords) {
            if index >= positions.len() || positions[index].replace(args.values.len()).is_some() {
                return Err(error(
                    self.source,
                    &call,
                    "repeat takes an object and optional times",
                ));
            }
            args.values.push(if index == 0 {
                self.expr(expression)?
            } else {
                self.integer_index(expression)?
            });
        }
        let object =
            positions[0].ok_or_else(|| error(self.source, &call, "repeat requires an object"))?;
        let ty = self.types.cursor(args.values[object].ty);
        args.order = positions.into_iter().flatten().collect();
        Ok(self.ordered_builtin(Builtin::Repeat, ty, args))
    }

    /// Construct a stored range without materializing its elements.
    pub(super) fn range_value(&mut self, call: ast::ExprCall<'_>) -> Result<Expr, String> {
        // Keep the established error result accepted by iterator consumers. A binding
        // error raises before the constructed value could reach the outer operation.
        if let Some(failure) = self.range_argument_error(call, self.types.cursor(Type::Int))? {
            return Ok(failure);
        }
        let range = Expr {
            ty: Type::Range,
            kind: ExprKind::Builtin(Builtin::RecordFromFields, self.range_bounds(call)?),
        };
        if call.arguments().args().len() < 3 {
            return Ok(range);
        }
        let slot = self.hidden(Type::Range);
        Ok(Expr {
            ty: Type::Range,
            kind: ExprKind::Scope {
                body: vec![
                    Statement::Assign(slot, range),
                    pipelines::check_range_step(self.range_field(slot, 2)),
                ],
                value: Box::new(self.local(slot)),
                clear: vec![slot],
            },
        })
    }

    pub(super) fn range_field(&self, slot: usize, index: usize) -> Expr {
        Expr {
            ty: Type::Int,
            kind: ExprKind::Field(Box::new(self.local(slot)), index),
        }
    }

    fn range_bounds(&mut self, call: ast::ExprCall<'_>) -> Result<Vec<Expr>, String> {
        self.reject_builtin_keywords(call)?;
        let args = call
            .arguments()
            .args()
            .iter()
            .map(|node| self.integer_index(node))
            .collect::<std::result::Result<Vec<_>, _>>()?;
        match args.as_slice() {
            [stop] => Ok(vec![Expr::integer(0), stop.clone(), Expr::integer(1)]),
            [start, stop] => Ok(vec![start.clone(), stop.clone(), Expr::integer(1)]),
            [_, _, _] => Ok(args),
            _ => Err(error(
                self.source,
                &call,
                "range takes one to three integers",
            )),
        }
    }

    /// Snapshot an iterable once before acquiring its independent, bounded cursor.
    pub(super) fn range_cursor(&mut self, value: Expr) -> Expr {
        self.range_consumer(value, None)
    }

    pub(super) fn range_index(&mut self, value: Expr, index: Expr) -> Expr {
        self.range_consumer(value, Some(index))
    }

    fn range_consumer(&mut self, value: Expr, index: Option<Expr>) -> Expr {
        let slot = self.hidden(Type::Range);
        let mut fields: Vec<_> = (0..3).map(|i| self.range_field(slot, i)).collect();
        let (ty, op) = if let Some(index) = index {
            fields.push(index);
            (Type::Int, Builtin::RangeIndex)
        } else {
            (
                self.types.cursor(Type::Int),
                Builtin::Progression { bounded: true },
            )
        };
        Expr {
            ty,
            kind: ExprKind::Scope {
                body: vec![Statement::Assign(slot, value)],
                clear: vec![slot],
                value: Box::new(Expr {
                    ty,
                    kind: ExprKind::Builtin(op, fields),
                }),
            },
        }
    }

    pub(super) fn cursor_source_value(&mut self, node: ast::Expr<'_>) -> Result<Expr, String> {
        if let ast::ExprKind::Call(call) = node.classify()
            && self.unshadowed_builtin(call.func(), "range")
        {
            if let Some(failure) = self.range_argument_error(call, self.types.cursor(Type::Int))? {
                return Ok(failure);
            }
            let args = self.range_bounds(call)?;
            return Ok(Expr {
                ty: self.types.cursor(Type::Int),
                kind: ExprKind::Builtin(Builtin::Progression { bounded: true }, args),
            });
        }
        let value = self.expr(node)?;
        Ok(if value.ty == Type::Range {
            self.range_cursor(value)
        } else {
            value
        })
    }

    fn cursor_source(&mut self, node: ast::Expr<'_>) -> Result<(Expr, Type), String> {
        let source = self.cursor_source_value(node)?;
        let element = self.cursor_source_element(source.ty).ok_or_else(|| {
            error(
                self.source,
                &node,
                "iterator source requires one concrete element type",
            )
        })?;
        Ok((source, element))
    }

    pub(super) fn cursor_source_element(&self, ty: Type) -> Option<Type> {
        match ty {
            Type::Str | Type::StrLiteral(_) => Some(Type::Str),
            Type::Bytes => Some(Type::Int),
            Type::VarTuple(_) => self.types.var_tuple_element(ty),
            Type::Tuple(_) => {
                let fields = self.types.fields(ty).unwrap();
                let first = fields.first().copied().unwrap_or(Type::Int);
                fields.iter().all(|&t| t == first).then_some(first)
            }
            ty => self
                .types
                .cursor_element(ty)
                .or_else(|| self.types.element(ty))
                .or_else(|| self.types.set_element(ty))
                .or_else(|| self.types.mapping(ty).map(|(key, _)| key)),
        }
    }

    /// tuple(list) snapshots the current elements, but tuple(tuple) keeps
    /// the same owner. The tag must survive until this observation.
    pub(super) fn iterable_tuple(
        &mut self,
        source: &Expr,
        at: &impl Ranged,
    ) -> Result<Option<Expr>, String> {
        if let Some(item) = self.types.sequence_union_element(source.ty)
            && self.types.sequence_tuple_element(source.ty) == Some(item)
        {
            return self.map_protocol_arms(source, at, "tuple", |checker, arm| {
                checker
                    .concrete_tuple(&arm)
                    .ok_or_else(|| error(checker.source, at, "expected a concrete sequence"))
            });
        }
        Ok(self.concrete_tuple(source))
    }

    fn concrete_tuple(&self, source: &Expr) -> Option<Expr> {
        if matches!(source.ty, Type::Tuple(_) | Type::VarTuple(_)) {
            return self
                .types
                .tuple_origin(source.ty)
                .is_none()
                .then(|| source.clone());
        }
        let input = self.deque_cursor(source.clone());
        let element = self.cursor_source_element(input.ty)?;
        Some(Expr {
            ty: self.types.var_tuple(element),
            kind: ExprKind::Builtin(Builtin::IterableTuple, vec![input]),
        })
    }

    /// Stored chain cursors may retain a live list and an existing iterator.
    /// Direct iteration uses the broader pipeline lowering in chain_input.
    pub(super) fn list_chain(&mut self, call: ast::ExprCall<'_>) -> Result<Expr, String> {
        self.reject_builtin_keywords(call)?;
        let Some([first, second]) = call.arguments().args().as_array() else {
            return Err(error(
                self.source,
                &call,
                "stored chain requires two inputs",
            ));
        };
        let prefix = self.expr(first)?;
        let Some(element) = self.types.element(prefix.ty) else {
            return Err(error(
                self.source,
                &first,
                "stored chain requires a list prefix",
            ));
        };
        let tail = self.cursor_source_value(second)?;
        if self.types.cursor_element(tail.ty) != Some(element) {
            return Err(error(
                self.source,
                &second,
                "stored chain requires an iterator with the same element type",
            ));
        }
        Ok(Expr {
            ty: self.types.cursor(element),
            kind: ExprKind::Builtin(Builtin::ListChain, vec![prefix, tail]),
        })
    }

    /// Constructors consume each input once, but return an independently pullable cursor.
    pub(super) fn starred_product(&mut self, call: ast::ExprCall<'_>) -> Result<Expr, String> {
        let Some([ast::ExprKind::Starred(star)]) = call
            .arguments()
            .args()
            .as_array()
            .map(|nodes| nodes.map(|node| node.classify()))
        else {
            return Err(error(
                self.source,
                &call,
                "starred product requires one unpacked argument",
            ));
        };
        if !call.arguments().keywords().is_empty() {
            return Err(error(
                self.source,
                &call,
                "starred product does not support keywords",
            ));
        }
        // Evaluate the entire list before snapshotting any pool. Its length
        // determines the row width at runtime, independently of pool size.
        let source = self.expr(star.value())?;
        let element = self
            .types
            .element(source.ty)
            .filter(|&pool| self.types.is_plain_tuple(pool))
            .and_then(|pool| self.types.homogeneous_tuple_element(pool))
            .ok_or_else(|| {
                error(
                    self.source,
                    &star,
                    "starred product requires a list of homogeneous plain tuples",
                )
            })?;
        Ok(Expr {
            ty: self.types.cursor(self.types.var_tuple(element)),
            kind: ExprKind::Builtin(Builtin::ProductPools, vec![source]),
        })
    }

    pub(super) fn combinatorial_cursor(
        &mut self,
        call: ast::ExprCall<'_>,
        op: ir::Combinatorial,
    ) -> Result<Expr, String> {
        use ir::Combinatorial::{Permutations, Product};

        let mut elements = Vec::new();
        let args = if op == Product {
            let mut values = Vec::new();
            for source in call.arguments().args() {
                let (value, element) = self.cursor_source(source)?;
                elements.push(element);
                values.push(value);
            }
            let repeat = match call.arguments().keywords() {
                items0 if let Some([]) = items0.as_array() => Expr::integer(1),
                items0
                    if let Some([kw]) = items0.as_array()
                        && kw
                            .arg()
                            .as_ref()
                            .is_some_and(|name| name.as_str() == "repeat") =>
                {
                    self.integer_index(kw.value())?
                }
                _ => {
                    return Err(error(
                        self.source,
                        &call,
                        "product accepts only the repeat keyword",
                    ));
                }
            };
            values.push(repeat);
            ir::CallArgs::positional(values)
        } else {
            let none = Expr::none();
            let params = [
                ("iterable", None),
                ("r", (op == Permutations).then_some(none)),
            ]
            .map(|(name, default)| Parameter {
                name: name.into(),
                ty: Type::Int,
                kind: ParameterKind::PositionalOrKeyword,
                default,
                sign_only: false,
            });
            self.arguments_with(call, &params, None, |checker, index, node| {
                if index == 0 {
                    let (value, element) = checker.cursor_source(node)?;
                    elements.push(element);
                    Ok(value)
                } else {
                    let value = checker.expr(node)?;
                    if op == Permutations
                        && (value.ty == Type::None
                            || checker.types.payload(value.ty) == Some(Type::Int))
                    {
                        Ok(value)
                    } else {
                        checker.index_value(value, &node)
                    }
                }
            })?
        };
        let parameter = &args.values[*args.order.last().unwrap()];
        // Retain fixed field types for destructuring. Large or runtime arities
        // use homogeneous tuple storage, without expanding their shape here.
        let size = match &parameter.kind {
            ExprKind::Int(value) => value.parse::<usize>().ok(),
            _ => None,
        };
        let row = if elements.is_empty() {
            self.types.tuple(vec![])
        } else if let Some(size) = size
            && size
                .checked_mul(elements.len())
                .is_some_and(|len| len <= 256)
        {
            self.types.tuple(elements.repeat(size))
        } else if elements.iter().all(|&element| element == elements[0]) {
            self.types.var_tuple(elements[0])
        } else {
            return Err(error(
                self.source,
                &call,
                "product of different element types requires a fixed result shape",
            ));
        };
        Ok(self.ordered_builtin(Builtin::Combinatorial(op), self.types.cursor(row), args))
    }

    pub(super) fn count_cursor(&mut self, call: ast::ExprCall<'_>) -> Result<Expr, String> {
        let params = [("start", 0), ("step", 1)].map(|(name, value)| Parameter {
            name: name.to_owned(),
            ty: Type::Int,
            kind: ParameterKind::PositionalOrKeyword,
            default: Some(Expr::integer(value)),
            sign_only: false,
        });
        let args = self.arguments_with(call, &params, None, |checker, _, node| {
            let value = checker.expr(node)?;
            if matches!(value.ty, Type::Float | Type::Int) {
                Ok(value)
            } else {
                Err(error(
                    checker.source,
                    &node,
                    "count requires exact int or float arguments",
                ))
            }
        })?;
        let start = args.values[args.order[0]].ty;
        let step = args.values[args.order[1]].ty;
        if start == Type::Int && step == Type::Float {
            return Err(error(
                self.source,
                &call,
                "count(int, float) changes its yielded type after the first pull",
            ));
        }
        Ok(self.ordered_builtin(
            Builtin::Progression { bounded: false },
            self.types.cursor(start),
            args,
        ))
    }

    pub(super) fn tee_cursor(&mut self, call: ast::ExprCall<'_>) -> Result<Expr, String> {
        self.reject_builtin_keywords(call)?;
        let (source, n) = match call.arguments().args() {
            items0 if let Some([source]) = items0.as_array() => (source, 2),
            items0 if let Some([source, n]) = items0.as_array() => {
                let n = if let ast::ExprKind::NumberLiteral(number) = n.classify()
                    && let ast::Number::Int(n) = &number.value()
                {
                    n.to_string().parse::<usize>().ok()
                } else {
                    None
                };
                (
                    source,
                    n.filter(|&n| n <= 256).ok_or_else(|| {
                        error(
                            self.source,
                            &call,
                            "tee needs a nonnegative fixed tuple size of at most 256",
                        )
                    })?,
                )
            }
            _ => {
                return Err(error(
                    self.source,
                    &call,
                    "tee takes an iterable and optional fork count",
                ));
            }
        };
        if n == 0 {
            // Do evaluate the supplied expression, but do not call iter on it.
            // range is represented by a private cursor even in this discarded position.
            let value = if matches!(source.classify(), ast::ExprKind::Call(call) if self.unshadowed_builtin(call.func(), "range"))
            {
                self.cursor_source(source)?.0
            } else {
                self.expr(source)?
            };
            let ty = self.types.tuple(Vec::new());
            return Ok(Expr {
                ty,
                kind: ExprKind::Scope {
                    body: vec![Statement::Expr(value)],
                    value: Box::new(Expr {
                        ty,
                        kind: ExprKind::Tuple(Vec::new()),
                    }),
                    clear: Vec::new(),
                },
            });
        }
        let (source, element) = self.cursor_source(source)?;
        let forks = self.types.tuple(vec![self.types.cursor(element); n]);
        Ok(Expr {
            ty: forks,
            kind: ExprKind::Builtin(Builtin::Tee, vec![source]),
        })
    }

    pub(super) fn source_adapter(&mut self, call: ast::ExprCall<'_>) -> Result<Expr, String> {
        self.reject_builtin_keywords(call)?;
        let Some(([source], bounds)) = call.arguments().args().split_first_chunk() else {
            return Err(error(self.source, &call, "missing iterator source"));
        };
        let (source, element) = self.cursor_source(source)?;
        let mut args = vec![source];
        let op = if self.resolve(call.func()) == Some(Binding::Intrinsic(Intrinsic::Cycle)) {
            if !bounds.is_empty() {
                return Err(error(self.source, &call, "cycle takes one iterable"));
            }
            Builtin::Cycle
        } else {
            let (start, stop, step) = match bounds {
                items0 if let Some([stop]) = items0.as_array() => (None, Some(stop), None),
                items0 if let Some([start, stop]) = items0.as_array() => {
                    (Some(start), Some(stop), None)
                }
                items0 if let Some([start, stop, step]) = items0.as_array() => {
                    (Some(start), Some(stop), Some(step))
                }
                _ => {
                    return Err(error(
                        self.source,
                        &call,
                        "islice takes two to four arguments",
                    ));
                }
            };
            for bound in [start, stop, step] {
                let value = match bound {
                    Some(node) => {
                        let value = self.expr(node)?;
                        let value = self.optional_scalar_value(value, Type::Int, node)?;
                        match value.ty {
                            Type::Int | Type::None => value,
                            ty if self.types.payload(ty) == Some(Type::Int) => value,
                            Type::Str | Type::Bytes | Type::Float => Expr {
                                ty: Type::Int,
                                kind: ExprKind::Scope {
                                    body: vec![Statement::Expr(value)],
                                    value: Box::new(Expr::integer(-1)),
                                    clear: Vec::new(),
                                },
                            },
                            _ => {
                                return Err(error(
                                    self.source,
                                    &node,
                                    "islice bounds require a supported index",
                                ));
                            }
                        }
                    }
                    None => Expr::none(),
                };
                args.push(value);
            }
            Builtin::Islice
        };
        Ok(Expr {
            ty: self.types.cursor(element),
            kind: ExprKind::Builtin(op, args),
        })
    }

    pub(super) fn cursor_length_hint(&mut self, call: ast::ExprCall<'_>) -> Result<Expr, String> {
        self.reject_builtin_keywords(call)?;
        let (source, default) = match call.arguments().args() {
            items0 if let Some([source]) = items0.as_array() => (source, None),
            items0 if let Some([source, default]) = items0.as_array() => (source, Some(default)),
            _ => {
                return Err(error(
                    self.source,
                    &call,
                    "length_hint requires an object and an optional integer default",
                ));
            }
        };
        let source = self.expr(source)?;
        if !matches!(source.ty, Type::Cursor(_)) {
            return Err(error(
                self.source,
                &call,
                "length_hint requires a supported iterator",
            ));
        }
        let default = if let Some(default) = default {
            self.integer_index(default)?
        } else {
            Expr::integer(0)
        };
        Ok(Expr {
            ty: Type::Int,
            kind: ExprKind::Builtin(Builtin::CursorLengthHint, vec![source, default]),
        })
    }

    pub(super) fn integer_index(&mut self, node: ast::Expr<'_>) -> Result<Expr, String> {
        let value = self.expr(node)?;
        self.index_value(value, &node)
    }

    pub(super) fn index_value(&self, value: Expr, node: &impl Ranged) -> Result<Expr, String> {
        let value = Self::enum_integer(value);
        if value.ty == Type::Bool {
            return Ok(Expr {
                ty: Type::Int,
                kind: ExprKind::Builtin(Builtin::Int(None), vec![value]),
            });
        }
        self.expect(Type::Int, value.ty, node)?;
        Ok(value)
    }

    /// A deque needs its own live iterator before an ordinary cursor
    /// consumer can borrow it. Keep the original receiver rooted once.
    fn deque_cursor(&self, source: Expr) -> Expr {
        let Some(element) = self.types.deque_element(source.ty) else {
            return source;
        };
        Expr {
            ty: self.types.cursor(element),
            kind: ExprKind::Builtin(Builtin::DequeIter { reverse: false }, vec![source]),
        }
    }

    /// Acquire the stream now, independently of whether it is ever
    /// pulled. An optional stream must raise at iter(None).
    pub(super) fn iter_stream(&mut self, source: Expr) -> Expr {
        let mut scope = calls::ArgumentScope::default();
        let mut stream = scope.hold(self, source);
        if let Some(ty) = self.types.payload(stream.ty) {
            let missing = Expr {
                ty: Type::Bool,
                kind: ExprKind::Builtin(Builtin::IsNone, vec![stream.clone()]),
            };
            stream = scope.hold(
                self,
                Expr {
                    ty,
                    kind: ExprKind::Conditional(
                        Box::new(missing),
                        Box::new(calls::type_error(
                            ty,
                            vec![],
                            "'NoneType' object is not iterable".into(),
                        )),
                        Box::new(Expr {
                            ty,
                            kind: ExprKind::Unwrap(Box::new(stream)),
                        }),
                    ),
                },
            );
        }
        scope.body.push(Statement::Expr(
            self.stream_iteration(stream.clone(), false),
        ));
        scope.finish(stream)
    }

    /// Acquire an erased iterable before its first pull, including any
    /// TypeError for non-iterables and closed-stream checks.
    pub(super) fn erased_cursor(&self, source: Expr) -> Expr {
        Expr {
            ty: self.types.cursor(Type::ObjectValue),
            kind: ExprKind::Builtin(Builtin::IterableCursor, vec![source]),
        }
    }

    /// A self-iterating record can cross an Iterator[T] boundary without
    /// materialization. Calling iter() on the resulting cursor must have no
    /// effects, so check the body as well as the declared result.
    pub(super) fn record_cursor_return(
        &mut self,
        value: Expr,
        expected: Type,
        at: &impl Ranged,
    ) -> Result<Expr, String> {
        let (Type::Class(class), Some(element)) = (value.ty, self.types.cursor_element(expected))
        else {
            return Ok(value);
        };
        if self.classes.has_concrete_subclasses(class) {
            return Ok(value);
        }
        let Some((_, iter)) = self.classes.source_method(class, "__iter__") else {
            return Ok(value);
        };
        let Some(receiver) = iter.parameters().iter_non_variadic().next() else {
            return Ok(value);
        };
        let Some([ast::StmtKind::Return(ret)]) = iter
            .body()
            .as_array()
            .map(|nodes| nodes.map(|node| node.classify()))
        else {
            return Ok(value);
        };
        if iter.is_async()
            || !iter.decorator_list().is_empty()
            || !matches!(ret.value().map(|node|node.classify()), Some(ast::ExprKind::Name(n)) if n.id() == receiver.name().as_str())
        {
            return Ok(value);
        }
        self.require_protocol(class, "__next__", at)?;
        let Some(next) = self.classes.methods[class].get("__next__") else {
            return Ok(value);
        };
        if next.asynchronous
            || next.returns != element
            || !matches!(next.params.as_slice(), [owner] if owner.ty == value.ty)
            || !next.method.is_some_and(|site| {
                site.kind(self.classes.declarations) == crate::classes::MethodKind::Instance
            })
        {
            return Ok(value);
        }
        let callback = self.callable_value(next, Some(value), None, at)?;
        Ok(Expr {
            ty: expected,
            kind: ExprKind::Builtin(Builtin::RecordCursor, vec![callback]),
        })
    }

    pub(super) fn iter_cursor(&mut self, call: ast::ExprCall<'_>) -> Result<Expr, String> {
        self.reject_builtin_keywords(call)?;
        let cursor = self.cursor_source_value(call.arguments().args().at(0))?;
        if cursor.ty == Type::ObjectValue
            || self.types.cursor_element(cursor.ty) == Some(Type::ObjectValue)
        {
            return Ok(self.erased_cursor(cursor));
        }
        if let Type::Class(class) = cursor.ty
            && self.classes.has_record_iterator(class)
        {
            let iterator = self.record_primitive(cursor, "__iter__", &[], &call)?;
            if self.types.cursor_element(iterator.ty).is_some()
                || self.can_iterate_stream(iterator.ty)
                || self.is_record_iterator(iterator.ty)
            {
                return Ok(iterator);
            }
            return Err(error(
                self.source,
                &call,
                "iter requires a first-class iterator result",
            ));
        }
        let ty = self.types.payload(cursor.ty).unwrap_or(cursor.ty);
        if self.can_iterate_stream(ty) {
            return Ok(self.iter_stream(cursor));
        }
        let cursor = self.deque_cursor(cursor);
        if matches!(cursor.ty, Type::CsvReader(_)) || self.types.cursor_element(cursor.ty).is_some()
        {
            return Ok(cursor);
        }
        self.builtin_container_cursor(cursor, &call)
    }

    /// Acquire an independent native iterator; no user-defined close,
    /// send or throw method can be observed on these built-in iterators.
    pub(super) fn builtin_container_cursor(
        &mut self,
        cursor: Expr,
        site: &impl ruff_text_size::Ranged,
    ) -> Result<Expr, String> {
        if matches!(
            cursor.ty,
            Type::Str
                | Type::StrLiteral(_)
                | Type::Bytes
                | Type::ListInt
                | Type::List(_)
                | Type::Tuple(_)
                | Type::VarTuple(_)
                | Type::Dict(_)
                | Type::Set(_)
        ) && let Some(element) = self.cursor_source_element(cursor.ty)
        {
            return Ok(Expr {
                ty: self.types.cursor(element),
                kind: ExprKind::Builtin(Builtin::IterableCursor, vec![cursor]),
            });
        }
        Err(error(
            self.source,
            site,
            &format!(
                "iter requires a supported iterator, got {}",
                self.type_name(cursor.ty)
            ),
        ))
    }

    pub(super) fn next_cursor(&mut self, call: ast::ExprCall<'_>) -> Result<Expr, String> {
        self.reject_builtin_keywords(call)?;
        let Some(([source], rest)) = call.arguments().args().split_first_chunk() else {
            return Err(error(self.source, &call, "next requires an iterator"));
        };
        if rest.len() > 1 {
            return Err(error(self.source, &call, "next takes at most one default"));
        }
        if let ast::ExprKind::Generator(generator) = source.classify() {
            let input = self.generator_input(generator, None, None, None)?;
            return self.next_prepared(input, rest, call);
        }
        if let ast::ExprKind::Call(inner) = source.classify()
            && let Some(pipeline) = self.bound_callback_pipeline(inner)
        {
            let consumption = if rest.is_empty() {
                pipelines::Consumption::RequiredNext
            } else {
                pipelines::Consumption::Normal
            };
            let input = self.callback_input(inner, None, pipeline, consumption, None)?;
            return self.next_prepared(input, rest, call);
        }
        let source = self.expr(source)?;
        if source.ty == Type::Unrepresented {
            let mut args = vec![source];
            if let Some([default]) = rest.as_array() {
                args.push(self.expr(default)?);
            }
            return Err(self.unsupported_builtin("next", &call));
        }
        self.next_value(source, rest, call)
    }

    pub(super) fn next_value(
        &mut self,
        source: Expr,
        rest: ast::NodeList<'_, ast::kind::Expr>,
        call: ast::ExprCall<'_>,
    ) -> Result<Expr, String> {
        let prepared = if self.is_record_iterator(source.ty) {
            if rest.is_empty() {
                // Preserve the original StopIteration, including its payload.
                return self.record_primitive(source, "__next__", &[], &call);
            }
            self.prepare_record_next(source, &call)?
        } else if matches!(source.ty, Type::CsvReader(_)) {
            if rest.is_empty() {
                return Ok(Expr {
                    ty: self.csv_row_type(source.ty),
                    kind: ExprKind::Builtin(Builtin::CsvNext { required: true }, vec![source]),
                });
            }
            self.prepare_csv_reader(source)
        } else if self.can_iterate_stream(source.ty) {
            let mut lines = self.prepare_file_lines(source);
            // next(stream) pulls directly. It does not invoke iter(stream)'s
            // separate closed-file check before readline.
            lines.acquire.clear();
            lines
        } else {
            let element = self
                .types
                .cursor_element(source.ty)
                .ok_or_else(|| error(self.source, &call, "next requires a supported iterator"))?;
            if rest.is_empty() {
                // A record adapter must propagate the original StopIteration
                // (including its arguments) to a required next() call.
                return Ok(Expr {
                    ty: element,
                    kind: ExprKind::Builtin(Builtin::RequiredCursorNext, vec![source]),
                });
            }
            self.prepare_cursor(source, element)
        };
        self.next_prepared(prepared, rest, call)
    }

    fn next_prepared(
        &mut self,
        prepared: pipelines::Prepared,
        rest: ast::NodeList<'_, ast::kind::Expr>,
        call: ast::ExprCall<'_>,
    ) -> Result<Expr, String> {
        let item = prepared.value;
        let element = self.locals[item];
        let ready = prepared.ready;
        // The outer input is already prepared. Evaluate the default before
        // pulling even when the iterator succeeds, then invalidate pull writes.
        let default = rest.first().map(|expr| self.expr(expr)).transpose()?;
        self.forget_pull_writes(&prepared);
        let mut body = prepared.evaluate;
        let mut clear = prepared.clear;
        let default = default.map(|default| {
            let slot = self.hidden(default.ty);
            body.push(Statement::Assign(slot, default));
            clear.push(slot);
            self.local(slot)
        });
        body.extend(prepared.acquire);
        body.extend(prepared.next);
        let value = if let Some(default) = default {
            let ty = self.types.join(element, default.ty).ok_or_else(|| {
                error(
                    self.source,
                    &call,
                    "next item and default need a common type",
                )
            })?;
            Expr {
                ty,
                kind: ExprKind::Conditional(
                    Box::new(self.local(ready)),
                    Box::new(self.coerce(self.local(item), ty, &call)?),
                    Box::new(self.coerce(default, ty, &call)?),
                ),
            }
        } else {
            body.push(Statement::If(
                self.local(ready),
                Vec::new(),
                vec![Statement::raise(Expr {
                    ty: Type::Exception,
                    kind: ExprKind::Exception {
                        kind: exception_kind("StopIteration").unwrap(),
                        message: None,
                    },
                })],
            ));
            self.local(item)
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
}
