//! Lazy adapters compose private pulls without materializing their inputs.

use super::*;
use crate::frontend::phase::Result;

impl Checker<'_> {
    pub(super) fn pairwise_input(
        &mut self,
        call: ast::ExprCall<'_>,
        element: Option<Type>,
    ) -> Result<Prepared, String> {
        self.reject_builtin_keywords(call)?;
        let Some([source]) = call.arguments().args().as_array() else {
            return Err(error(self.source, &call, "pairwise requires one iterable"));
        };
        let hint = element.and_then(|ty| self.types.homogeneous_tuple_element(ty));
        let input = self.expansion_input(source, hint)?;
        let mut input = self.prepare_iteration(input, &source, false)?;
        let item = input.value;
        let item_type = self.locals[item];
        let ty = self.types.tuple(vec![item_type; 2]);
        let value = self.hidden(ty);
        let previous = self.hidden(item_type);
        let started = self.hidden(Type::Bool);
        input.evaluate.append(&mut input.acquire);
        input
            .evaluate
            .push(Statement::Assign(started, Expr::boolean(false)));
        let cache = self.iterator_tuple_cache(ty, &mut input.evaluate, &mut input.clear);
        let mut emit = if let Some(cache) = cache {
            vec![
                Statement::Assign(
                    value,
                    Expr {
                        ty,
                        kind: ExprKind::Builtin(Builtin::TupleCacheResult, vec![self.local(cache)]),
                    },
                ),
                Statement::set_field(self.local(value), 0, self.local(previous)),
                Statement::set_field(self.local(value), 1, self.local(item)),
            ]
        } else {
            vec![Statement::Assign(
                value,
                Expr {
                    ty,
                    kind: ExprKind::Tuple(vec![self.local(previous), self.local(item)]),
                },
            )]
        };
        emit.extend([Statement::Move(previous, item), Statement::Break]);
        // The first request alone pulls two items. Writing the source pull
        // once keeps deeply nested pairs from doubling their code at each level.
        let mut step = std::mem::take(&mut input.next);
        step.extend([
            Statement::If(
                not(self.local(input.ready)),
                vec![Statement::Break],
                Vec::new(),
            ),
            Statement::If(self.local(started), emit, Vec::new()),
            Statement::Move(previous, item),
            Statement::Assign(started, Expr::boolean(true)),
        ]);
        input.next = vec![
            Statement::Clear(value),
            Statement::While(Expr::boolean(true), step, Vec::new()),
        ];
        input.value = value;
        input.clear.extend([previous, started, value]);
        input.elementless = false;
        Ok(input)
    }

    pub(super) fn compress_input(
        &mut self,
        call: ast::ExprCall<'_>,
        element: Option<Type>,
    ) -> Result<Prepared, String> {
        self.reject_builtin_keywords(call)?;
        let Some([data, selectors]) = call.arguments().args().as_array() else {
            return Err(error(
                self.source,
                &call,
                "compress requires data and selectors",
            ));
        };
        let source = self.expansion_input(data, element)?;
        let mut input = self.prepare_iteration(source, &data, false)?;
        let source = self.expansion_input(selectors, None)?;
        let mut flags = self.prepare_iteration(source, &selectors, false)?;
        input.evaluate.append(&mut flags.evaluate);
        input.evaluate.append(&mut input.acquire);
        input.evaluate.append(&mut flags.acquire);
        let ready = self.hidden(Type::Bool);
        let mut step = std::mem::take(&mut input.next);
        step.push(Statement::If(
            not(self.local(input.ready)),
            vec![Statement::Break],
            Vec::new(),
        ));
        step.append(&mut flags.next);
        let stop = vec![Statement::Clear(input.value), Statement::Break];
        step.push(Statement::If(
            not(self.local(flags.ready)),
            stop.clone(),
            Vec::new(),
        ));
        let test = self.test_truth(self.local(flags.value), &call)?;
        step.extend(catch_stop_iteration(
            self.types,
            vec![Statement::Assign(ready, test)],
            stop,
        ));
        step.push(Statement::Clear(flags.value));
        step.push(Statement::If(
            not(self.local(ready)),
            vec![Statement::Clear(input.value)],
            Vec::new(),
        ));
        input.next = vec![
            Statement::Clear(input.value),
            Statement::Assign(ready, Expr::boolean(false)),
            Statement::While(not(self.local(ready)), step, Vec::new()),
        ];
        input.ready = ready;
        input.clear.extend(flags.clear);
        input.clear.push(ready);
        input.writes.extend(flags.writes);
        Ok(input)
    }

    pub(super) fn starmap_callback(
        &mut self,
        input: &mut Prepared,
        callback: ItemCallback<'_, '_>,
        element: Option<Type>,
        call: ast::ExprCall<'_>,
    ) -> Result<Expr, String> {
        let fields = self
            .types
            .fields(self.locals[input.value])
            .ok_or_else(|| error(self.source, &call, "starmap requires fixed tuple items"))?;
        let callback = callback.bind_params(self, &fields, element)?;
        let Some((params, returns)) = self
            .types
            .signature(callback.ty)
            .filter(|(params, _)| params.len() == fields.len())
        else {
            return Err(error(
                self.source,
                &call,
                "starmap requires a callable matching the tuple fields",
            ));
        };
        let mut args = Vec::new();
        for (index, (ty, parameter)) in fields.into_iter().zip(params).enumerate() {
            let field = Expr {
                ty,
                kind: ExprKind::Field(Box::new(self.local(input.value)), index),
            };
            args.push(self.coerce(field, parameter, &call)?);
        }
        let args = ir::CallArgs::positional(args);
        Ok(self.invoke_pipeline(input, callback, 0, args, returns).0)
    }
}
