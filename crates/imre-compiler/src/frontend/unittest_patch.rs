//! Native argument binding and context cleanup for unittest.mock.patch.dict.

use super::*;

impl Checker<'_> {
    /// Bind values and keyword updates in caller order. A literal iterable of
    /// pairs becomes an ordinary dictionary with normal last-key-wins behavior.
    pub(super) fn mock_dictionary_call(
        &mut self,
        call: ast::ExprCall<'_>,
        class: usize,
        receiver: Expr,
    ) -> Result<Expr, String> {
        let sig = self.classes.methods[class]["_dictionary"].clone();
        let dict = sig.params[1].ty;
        let optional = sig.params[2].ty;
        let root = self.hidden(receiver.ty);
        let mut body = vec![Statement::Assign(root, receiver)];
        let mut clear = vec![root];
        let mut slots = [None; 3];
        let mut extras = Vec::new();
        if call.arguments().args().len() > 3 {
            return Err(error(
                self.source,
                &call,
                "patch.dict takes at most three positional arguments",
            ));
        }
        let mut arguments = call
            .arguments()
            .args()
            .iter()
            .enumerate()
            .map(|(index, arg)| (Some(index), None, arg))
            .collect::<Vec<_>>();
        for kw in call.arguments().keywords() {
            let Some(name) = kw.arg().map(|id| id.as_str()) else {
                return Err(error(
                    self.source,
                    &kw,
                    "patch.dict requires named keyword updates",
                ));
            };
            let index = match name {
                "in_dict" => Some(0),
                "values" => Some(1),
                "clear" => Some(2),
                _ => None,
            };
            arguments.push((index, Some(name), kw.value()));
        }
        for (index, name, arg) in arguments {
            let value = match index {
                Some(0) => self.expr_expected_if(arg, dict, |_, ty| {
                    matches!(ty, Type::Str | Type::StrLiteral(_))
                })?,
                Some(1)
                    if matches!(
                        arg.classify(),
                        ast::ExprKind::List(_) | ast::ExprKind::Tuple(_)
                    ) =>
                {
                    let items = match arg.classify() {
                        ast::ExprKind::List(list) => &list.elts(),
                        ast::ExprKind::Tuple(tuple) => &tuple.elts(),
                        _ => unreachable!(),
                    };
                    let mut entries = Vec::new();
                    for item in items.iter() {
                        let pair = match item.classify() {
                            ast::ExprKind::List(list) => &list.elts(),
                            ast::ExprKind::Tuple(tuple) => &tuple.elts(),
                            _ => {
                                return Err(error(
                                    self.source,
                                    &item,
                                    "patch.dict needs a literal pair or a native mapping",
                                ));
                            }
                        };
                        let Some([key, value]) = pair.as_array() else {
                            return Err(error(
                                self.source,
                                &item,
                                "patch.dict update requires pairs of length two",
                            ));
                        };
                        entries.push((
                            self.expr_expected(key, Type::Str)?,
                            self.expr_expected(value, Type::Str)?,
                        ));
                    }
                    self.coerce(
                        Expr {
                            ty: dict,
                            kind: ExprKind::dict_pairs(entries),
                        },
                        optional,
                        &arg,
                    )?
                }
                Some(1) => self.expr_expected(arg, optional)?,
                Some(2) => self.expr_expected(arg, Type::Bool)?,
                None => self.expr_expected(arg, Type::Str)?,
                _ => unreachable!(),
            };
            let slot = self.hidden(value.ty);
            body.push(Statement::Assign(slot, value));
            clear.push(slot);
            if let Some(index) = index {
                if slots[index].replace(slot).is_some() {
                    return Err(error(self.source, &arg, "duplicate patch.dict argument"));
                }
            } else {
                extras.push((unpacking::string(name.unwrap()), self.local(slot)));
            }
        }
        let target =
            slots[0].ok_or_else(|| error(self.source, &call, "patch.dict requires a mapping"))?;
        if self.locals[target] != dict {
            return Err(self.unsupported_builtin("unittest.mock.patch.dict", &call));
        }
        let values = if let Some(slot) = slots[1] {
            self.local(slot)
        } else {
            self.coerce(
                Expr {
                    ty: dict,
                    kind: ExprKind::Dict(Vec::new()),
                },
                optional,
                &call,
            )?
        };
        let reset = slots[2].map_or(Expr::boolean(false), |slot| self.local(slot));
        let kwargs = Expr {
            ty: dict,
            kind: ExprKind::dict_pairs(extras),
        };
        self.calls.insert(sig.id);
        let result = Expr {
            ty: sig.returns,
            kind: ExprKind::Call(
                sig.id,
                ir::CallArgs::positional(vec![
                    self.local(root),
                    self.local(target),
                    values,
                    reset,
                    kwargs,
                ]),
            ),
        };
        Ok(Expr {
            ty: result.ty,
            kind: ExprKind::Scope {
                body,
                value: Box::new(result),
                clear,
            },
        })
    }

    /// A dictionary patch returns the original mapping itself, and restores its
    /// entire snapshot, including keys inserted or deleted by the protected body.
    pub(super) fn mock_dictionary_context<'s>(
        &mut self,
        out: &'s mut Vec<Statement>,
        item: ast::WithItem<'_>,
        class: usize,
        manager: Expr,
    ) -> Result<&'s mut Vec<Statement>, String> {
        let saved = self.hidden(manager.ty);
        let (enter_id, enter_ty) = {
            let sig = &self.classes.methods[class]["__enter__"];
            (sig.id, sig.returns)
        };
        let exit = self.classes.methods[class]["_exit"].id;
        self.calls.extend([enter_id, exit]);
        let call = |id, ty| Expr {
            ty,
            kind: ExprKind::Call(id, ir::CallArgs::positional(vec![self.local(saved)])),
        };
        let value = call(enter_id, enter_ty);
        let restore = Statement::Expr(call(exit, Type::Bool));
        let entered = self.hidden(enter_ty);
        let mut protected = Vec::new();
        if let Some(target) = &item.optional_vars() {
            self.assign(*target, self.local(entered), Some(&mut protected))?;
        }
        Ok(contexts::enter_native(
            out,
            vec![
                Statement::Assign(saved, manager),
                Statement::Assign(entered, value),
            ],
            protected,
            Vec::new(),
            restore,
            vec![saved, entered],
        ))
    }
}
