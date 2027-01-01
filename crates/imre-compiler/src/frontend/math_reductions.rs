//! Borrow numeric sequences directly, or reduce a native iterator as it pulls.
use super::*;

fn op(kind: Builtin, ty: Type, args: Vec<Expr>) -> Expr {
    Expr {
        ty,
        kind: ExprKind::Builtin(kind, args),
    }
}

impl Checker<'_> {
    pub(super) fn float_product(
        &mut self,
        call: ast::ExprCall<'_>,
        input: Iteration,
        start: Expr,
        convert: bool,
    ) -> Result<Expr, String> {
        if !matches!(start.ty, Type::Int | Type::Float) {
            return Err(self.unsupported_builtin("math.prod", &call));
        }
        let tuple = matches!(&input, Iteration::Container { iterable, .. } if matches!(iterable.ty,Type::Tuple(_)));
        let nonempty = matches!(&input, Iteration::Container { iterable, .. } if iterable.is_nonempty_list_literal());
        let mut scope = calls::ArgumentScope::default();
        let input = self.capture_consumer_input(input, &mut scope.body, &mut scope.clear);
        let first = self.hidden(start.ty);
        let mut product = first;
        let float = if start.ty == Type::Int {
            self.hidden(Type::Float)
        } else {
            first
        };
        scope.clear.push(first);
        let mut init = vec![Statement::Assign(first, start)];

        // For a runtime-length float iterable an empty product is still
        // the original integer. A huge integer must not overflow before the
        // first pull (or at all on an empty input).
        let seen = if float != first && !tuple {
            let seen = self.hidden(Type::Bool);
            init.push(Statement::Assign(seen, Expr::boolean(false)));
            Some(seen)
        } else {
            None
        };
        if !convert {
            scope.body.append(&mut init);
        }
        scope.body.extend(
            self.expand_items_after(input, &call, init, |checker, value| {
                let as_int = convert || value.ty == Type::Bool;
                let value = checker.consumer_value(value, as_int, &call)?;
                if !matches!(value.ty, Type::Int | Type::Float) {
                    return Err(checker.unsupported_builtin("math.prod", &call));
                }
                let mut step = Vec::new();
                if let Some(seen) = seen {
                    step.push(Statement::If(
                        checker.local(seen),
                        vec![],
                        vec![
                            Statement::Assign(
                                float,
                                op(
                                    Builtin::Float(None),
                                    Type::Float,
                                    vec![checker.local(first)],
                                ),
                            ),
                            Statement::Assign(seen, Expr::boolean(true)),
                        ],
                    ));
                    product = float;
                }
                let next = checker.binary_expr(
                    ast::Operator::Mult,
                    checker.local(product),
                    value,
                    call,
                )?;
                if next.ty == Type::Float {
                    product = float;
                }
                step.push(Statement::Assign(product, next));
                Ok(step)
            })?,
        );
        let value = if let Some(seen) = seen
            && !nonempty
        {
            Expr {
                ty: Type::ObjectValue,
                kind: ExprKind::Conditional(
                    Box::new(self.local(seen)),
                    Box::new(self.local(float).into_object_value()),
                    Box::new(self.local(first).into_object_value()),
                ),
            }
        } else {
            self.local(product)
        };
        Ok(scope.finish(value))
    }

    pub(super) fn math_reduction(
        &mut self,
        call: ast::ExprCall<'_>,
        name: &str,
    ) -> Result<Expr, String> {
        if !call.arguments().keywords().is_empty() {
            return Err(self.unsupported_builtin(name, &call));
        }
        let args = call.arguments().args();
        let points = match (name, args) {
            ("math.fsum", items0) if let Some([source]) = items0.as_array() => {
                return self.float_sum(source);
            }
            ("math.dist", items0) if let Some([left, right]) = items0.as_array() => {
                vec![self.expr(left)?, self.expr(right)?]
            }
            ("math.hypot", items0) if let Some([]) = items0.as_array() => {
                return Ok(Expr {
                    ty: Type::Float,
                    kind: ExprKind::Float(0.0),
                });
            }
            ("math.hypot", items0)
                if let Some([ast::ExprKind::Starred(s)]) = items0
                    .as_array()
                    .map(|nodes| nodes.map(|node| node.classify())) =>
            {
                vec![self.expr(s.value())?]
            }
            ("math.hypot", args) => {
                let mut coords = Vec::new();
                for arg in args {
                    let mut value = self.expr(arg)?;
                    if value.ty == Type::Bool {
                        value = self.consumer_value(value, true, &arg)?;
                    }
                    if !matches!(value.ty, Type::Int | Type::Float) {
                        return Err(self.unsupported_builtin(name, &call));
                    }
                    coords.push(value);
                }
                return Ok(op(Builtin::Hypot, Type::Float, coords));
            }
            _ => return Err(self.unsupported_builtin(name, &call)),
        };
        if !points.iter().all(|p| self.types.numeric_sequence(p.ty)) {
            return Err(error(
                self.source,
                &call,
                "coordinates require a numeric list or tuple",
            ));
        }
        Ok(op(Builtin::Distance, Type::Float, points))
    }

    fn float_sum(&mut self, source: ast::Expr<'_>) -> Result<Expr, String> {
        let (input, convert) = self.consumer_input(source, None)?;
        if !convert
            && let Iteration::Container {
                iterable,
                items: false,
            } = &input
            && self.types.numeric_sequence(iterable.ty)
        {
            return Ok(op(Builtin::Fsum, Type::Float, vec![iterable.clone()]));
        }
        let mut scope = calls::ArgumentScope::default();
        let input = self.capture_consumer_input(input, &mut scope.body, &mut scope.clear);
        let sum = scope.hold(self, op(Builtin::FsumNew, Type::PlainObject, vec![]));
        scope
            .body
            .extend(self.expand_items(input, &source, |checker, value| {
                let value = checker.consumer_value(value, convert, &source)?;
                let value = match value.ty {
                    Type::Float => value,
                    Type::Int | Type::Bool => op(Builtin::Float(None), Type::Float, vec![value]),
                    _ => {
                        return Err(error(
                            checker.source,
                            &source,
                            "math.fsum requires numeric elements",
                        ));
                    }
                };
                Ok(vec![Statement::Expr(op(
                    Builtin::FsumAdd,
                    Type::None,
                    vec![sum.clone(), value],
                ))])
            })?);
        Ok(scope.finish(op(Builtin::FsumFinish, Type::Float, vec![sum])))
    }
}
