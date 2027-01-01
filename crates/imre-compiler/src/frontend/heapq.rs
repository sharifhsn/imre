use super::*;
use ir::Heap;

impl Checker<'_> {
    pub(super) fn heap_call(
        &mut self,
        call: ast::ExprCall<'_>,
        op: Heap,
        max: bool,
    ) -> Result<Expr, String> {
        let mut args = Vec::new();
        let positional = call.arguments().args();
        if let Heap::Merge = op {
            let mut element = None;
            for node in positional {
                let value = self.expr(node)?;
                let item = self.heap_element(value.ty, node)?;
                if *element.get_or_insert(item) != item {
                    return Err(error(
                        self.source,
                        &node,
                        "heapq.merge requires matching list types",
                    ));
                }
                args.push(value);
            }
            let mut reverse = Expr::boolean(false);
            for kw in call.arguments().keywords() {
                match kw.arg().as_ref().map(|a| a.as_str()) {
                    Some("reverse") => reverse = self.expr_expected(kw.value(), Type::Bool)?,
                    Some("key")
                        if matches!(kw.value().classify(), ast::ExprKind::NoneLiteral(_)) => {}
                    _ => {
                        return Err(error(
                            self.source,
                            &kw,
                            "heapq.merge supports only reverse and key=None",
                        ));
                    }
                }
            }
            args.push(reverse);
            return Ok(Expr {
                ty: self.types.cursor(element.unwrap_or(Type::Int)),
                kind: ExprKind::Builtin(Builtin::Heap(op, false), args),
            });
        }
        if let Heap::Select = op {
            let params = [
                parameter("n", Type::Int, None),
                parameter("iterable", Type::ListInt, None),
                parameter("key", Type::None, Some(Expr::none())),
            ];
            let args = self.arguments_with(call, &params, None, |checker, i, expr| match i {
                0 => checker.integer_index(expr),
                1 => {
                    let list = checker.expr(expr)?;
                    checker.heap_element(list.ty, expr)?;
                    Ok(list)
                }
                _ if matches!(expr.classify(), ast::ExprKind::NoneLiteral(_)) => Ok(Expr::none()),
                _ => Err(error(
                    checker.source,
                    &expr,
                    "native heapq selection requires key=None",
                )),
            })?;
            let ty = args.values[args.order[1]].ty;
            return Ok(self.ordered_builtin(Builtin::Heap(op, max), ty, args));
        }

        self.reject_builtin_keywords(call)?;
        let arity = if matches!(op, Heap::Heapify | Heap::Pop) {
            1
        } else {
            2
        };
        if positional.len() != arity {
            return Err(error(
                self.source,
                &call,
                &format!("heapq operation expects {arity} positional arguments"),
            ));
        }
        let list = self.expr(positional.at(0))?;
        // The in-place heap operations use bare less-than, including for NaNs.
        // Stable top-k and merge additionally require a total order.
        let item = if let Some(item) = self.types.element(list.ty)
            && (item == Type::Float || self.types.float_priority(item))
        {
            item
        } else {
            self.heap_element(list.ty, positional.at(0))?
        };
        args.push(list);
        if let Some(node) = positional.get(1) {
            let value = self.expr(node)?;
            self.expect(item, value.ty, &node)?;
            args.push(value);
        }
        Ok(Expr {
            ty: if matches!(op, Heap::Heapify | Heap::Push) {
                Type::None
            } else {
                item
            },
            kind: ExprKind::Builtin(Builtin::Heap(op, max), args),
        })
    }

    fn heap_element(&self, list: Type, node: ast::Expr<'_>) -> Result<Type, String> {
        self.types
            .element(list)
            .filter(|&item| {
                self.types.ordered_key(item)
                    && self
                        .types
                        .fields(item)
                        .is_none_or(|fields| fields.iter().all(|ty| !matches!(ty, Type::Tuple(_))))
            })
            .ok_or_else(|| {
                error(
                    self.source,
                    &node,
                    "heapq requires an exact list of ordered scalar or flat tuple elements. Float elements or fields are supported only by in-place heap operations",
                )
            })
    }
}
