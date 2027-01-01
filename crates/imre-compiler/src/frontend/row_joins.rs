//! Join a sequence or render its integer fields without collecting another list.

use super::*;

pub(super) struct RowJoin<'a> {
    pub separator: &'a Expr,
    pub source: ast::Expr<'a>,
    pub site: ir::FixedOrigin,
    pub result: Option<Expr>,
}

pub(super) enum JoinSource {
    Bytes(Expr),
    Ints(Expr),
    Strings(Expr),
    Range(Vec<Expr>),
    Fixed(Vec<Expr>),
}

fn fixed_fields(items: &[Expr]) -> Option<Vec<Expr>> {
    let mut fields = Vec::with_capacity(items.len());
    for item in items {
        let ExprKind::Builtin(Builtin::UnionInject, args) = &item.kind else {
            return None;
        };
        let [field] = args.as_slice() else {
            return None;
        };
        if !matches!(field.ty, Type::Str | Type::Int) {
            return None;
        }
        fields.push(field.clone());
    }
    // Nonempty decimal digits prevent concat from returning a sole
    // nonempty string input by identity.
    fields.iter().any(|f| f.ty == Type::Int).then_some(fields)
}

/// Only elide a slice immediately consumed by decimal formatting. The
/// separator, source and bounds must still evaluate once, in that order.
fn decimal_fields(bytes: Expr, bound: Type) -> Vec<Expr> {
    let unit_step = |step: &Expr| {
        crate::ir::omitted(step)
            || matches!(&step.kind, ExprKind::Present(n) if n.tagged_integer_literal() == Some(1))
    };
    match bytes.kind {
        ExprKind::Builtin(Builtin::Slice, mut parts) if unit_step(&parts[3]) => {
            parts.pop();
            parts
        }
        _ => vec![bytes, Expr::absent(bound), Expr::absent(bound)],
    }
}

impl Checker<'_> {
    /// Iteration preparation takes ownership of the source. Only save an
    /// alternative for those layouts the renderer can consume directly.
    pub(super) fn join_candidate(&self, input: &Iteration) -> Option<JoinSource> {
        if self.graph.plain_native {
            return None;
        }
        if let Iteration::Range(args) = input {
            // A zero step fails before the generator starts. Leave a dynamic
            // step and its check at the original range call.
            if let [_, _, step] = args.as_slice()
                && matches!(step.tagged_integer_literal(), None | Some(0))
            {
                return None;
            }
            let mut bounds = args.clone();
            if bounds.len() == 1 {
                bounds.insert(0, Expr::integer(0));
            }
            if bounds.len() == 2 {
                bounds.push(Expr::integer(1));
            }
            return Some(JoinSource::Range(bounds));
        }
        let Iteration::Container {
            iterable,
            items: false,
        } = input
        else {
            return None;
        };
        match iterable.ty {
            Type::Bytes | Type::ByteArray => Some(JoinSource::Bytes(iterable.clone())),
            Type::ListInt => Some(JoinSource::Ints(iterable.clone())),
            ty if self.types.is_string_sequence(ty) => Some(JoinSource::Strings(iterable.clone())),
            _ if let ExprKind::List(items) = &iterable.kind
                && (2..=ir::STACK_USE_GUIDELINE).contains(&items.len())
                && self.types.element(iterable.ty) == Some(self.types.string_or_int()) =>
            {
                fixed_fields(items).map(JoinSource::Fixed)
            }
            _ => None,
        }
    }

    /// Scalar lowering erases casts and lone f-string fields. Preserve the
    /// span of the operation inside them that actually formats the integer.
    fn row_conversion_origin(&mut self, mut expr: ast::Expr<'_>) -> ir::FixedOrigin {
        let mut range = expr.range();
        loop {
            if let ast::ExprKind::FString(f) = expr.classify()
                && let Some(field) = f.value().elements().find_map(|e| e.as_interpolation())
            {
                range = field.range();
                expr = field.expression();
                continue;
            }
            if let ast::ExprKind::Call(call) = expr.classify() {
                if self.resolve(call.func()) == Some(Binding::Intrinsic(Intrinsic::Cast))
                    && let Some([_, value]) = call.arguments().args().as_array()
                {
                    expr = value;
                    continue;
                }
                if self.unshadowed_builtin(call.func(), "str") {
                    break self.call_origin(call);
                }
            }
            break self.fixed_origin(range, None);
        }
    }
}

impl RowJoin<'_> {
    pub(super) fn generator_frame(&self) -> Arc<ir::FixedFrame> {
        Arc::new(ir::FixedFrame {
            filename: self.site.frame.filename.clone(),
            function: ast::name::Name::new_static("<genexpr>"),
            caller: Some(self.site.clone()),
        })
    }

    /// This is a private item, so a checked str(item) cannot call back
    /// into Python between pulls. Its spelling and target name don't matter.
    pub(super) fn check(
        &mut self,
        checker: &mut Checker<'_>,
        source: Option<JoinSource>,
        target: usize,
        yielded: &mut Expr,
    ) {
        if let Some(JoinSource::Strings(values)) = source {
            // With no intervening code, iteration preserves the exact strings.
            if matches!(yielded.kind, ExprKind::Local(i) if i == target) {
                self.render(checker, Builtin::StringJoin, vec![values]);
            }
            return;
        }
        let ExprKind::Builtin(op @ Builtin::Str(_), args) = &mut yielded.kind else {
            return;
        };
        let [item] = args.as_slice() else { return };
        if !matches!(item.kind, ExprKind::Local(i) if i == target)
            || item.ty != Type::Int && item.ty != checker.types.string_or_int()
        {
            return;
        }
        let generator = self.source.is_generator_expr();
        if let Some(JoinSource::Bytes(bytes)) = source {
            if generator || self.source.is_list_comp_expr() {
                let fields = decimal_fields(bytes, checker.types.optional(Type::Int));
                self.render(checker, Builtin::JoinDecimalBytes, fields);
            }
            return;
        }
        let origins = Arc::new(ir::JoinOrigins {
            join: self.site.clone(),
            conversion: match self.source.classify() {
                ast::ExprKind::Generator(g) => {
                    let mut origin = checker.row_conversion_origin(g.elt());
                    origin.frame = self.generator_frame();
                    Some(origin)
                }
                ast::ExprKind::ListComp(c) => Some(checker.row_conversion_origin(c.elt())),
                _ => None,
            },
        });
        let (op, fields) = match source {
            Some(JoinSource::Ints(list)) => (Builtin::JoinInts(origins), vec![list]),
            Some(JoinSource::Range(bounds)) => (Builtin::JoinIntRange(origins), bounds),
            Some(JoinSource::Fixed(fields)) => (Builtin::JoinFixedRow(origins), fields),
            _ => {
                // Keep the same digit-limit traceback on the ordinary path.
                *op = Builtin::Str(Some(Box::new(origins.item().clone())));
                return;
            }
        };
        self.render(checker, op, fields);
    }

    fn render(&mut self, checker: &Checker<'_>, op: Builtin, mut args: Vec<Expr>) {
        let op = if self.source.is_generator_expr() {
            Builtin::GeneratorJoin {
                module: checker.runtime_module_name(checker.module).to_owned(),
                render: Box::new(op),
            }
        } else {
            op
        };
        args.insert(0, self.separator.clone());
        self.result = Some(Expr {
            ty: Type::Str,
            kind: ExprKind::Builtin(op, args),
        });
    }
}

/// Expose the direct render operation to stream fusion in untracked programs.
pub(super) fn resolve_generator(value: &mut Expr, locals: &mut Vec<Type>, track_frames: bool) {
    let ExprKind::Builtin(Builtin::GeneratorJoin { module, render }, args) = &mut value.kind else {
        return;
    };
    let render = std::mem::replace(render.as_mut(), Builtin::StringJoin);
    if !track_frames {
        value.kind = ExprKind::Builtin(render, std::mem::take(args));
        return;
    }

    let mut body = Vec::new();
    let mut clear = Vec::new();
    let mut hold = |e: &mut Expr| {
        let slot = locals.len();
        let local = Expr::local(slot, e.ty);
        locals.push(e.ty);
        clear.push(slot);
        Statement::Assign(slot, std::mem::replace(e, local))
    };
    // Evaluate effects in the caller before entering the generator.
    if let Some(last) = args
        .iter()
        .rposition(|e| !matches!(e.kind, ExprKind::Local(_) | ExprKind::Str(_)))
    {
        body.extend(args[..=last].iter_mut().map(&mut hold));
    }
    let converts_in_frame = matches!(
        render,
        Builtin::JoinInts(_) | Builtin::JoinFixedRow(_) | Builtin::JoinIntRange(_)
    );
    let mut result = Expr {
        ty: Type::Str,
        kind: ExprKind::Builtin(render, std::mem::take(args)),
    };
    // Even an empty generator consumes a frame. Decimal conversion can
    // also hit the digit limit while that frame is still active.
    let mut steps = Vec::new();
    if converts_in_frame {
        steps.push(hold(&mut result));
    }
    body.push(pipelines::generator_frame(std::mem::take(module), steps));
    *value = Expr::scope(body, result, clear);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn inputs(source: &str) -> [String; 2] {
        [
            format!("str(x) for x in {source}"),
            format!("map(str, {source})"),
        ]
    }

    fn body(items: &str, plain_native: bool) -> String {
        let src = format!(
            "def render(s: str, i: int, data: list[int]) -> str:\n    return s.join({items})\n"
        );
        let opts = crate::CompileOptions {
            plain_native,
            ..Default::default()
        };
        let llvm = crate::compile(&src, &opts).unwrap();
        llvm.split_once("@fn_0(")
            .unwrap()
            .1
            .split_once("\n}")
            .unwrap()
            .0
            .to_owned()
    }

    #[test]
    fn integer_lists_use_the_bulk_writer_only_when_specialization_is_enabled() {
        for source in ["data", "[i, 1]"] {
            for items in inputs(source) {
                for plain in [false, true] {
                    let ir = body(&items, plain);
                    assert_eq!(
                        ir.contains("call ptr @imre_str_join_ints("),
                        !plain,
                        "{items}"
                    );
                    assert_eq!(ir.contains("call ptr @imre_str_join("), plain, "{items}");
                }
            }
        }
    }

    #[test]
    fn an_adapter_must_run_its_own_pulls() {
        for source in ["reversed(data)", "filter(None, data)"] {
            for items in inputs(source) {
                let ir = body(&items, false);
                assert!(ir.contains("call ptr @imre_str_join("), "{items}");
            }
        }
    }

    #[test]
    fn fixed_row_polls_for_each_field_and_exhaustion() {
        for items in inputs("[s, i]") {
            let ir = body(&items, false);
            assert!(ir.contains("call ptr @imre_str_concat_parts("), "{items}");
            assert_eq!(
                ir.matches("call i1 @imre_typed_interrupt(").count(),
                3,
                "{items}"
            );
            let plain = body(&items, true);
            assert!(plain.contains("call ptr @imre_str_join("), "{items}");
        }
    }

    #[test]
    fn wide_mixed_rows_use_a_list_without_per_field_stack_buffers() {
        let row = format!("[{}s]", "i, ".repeat(ir::STACK_USE_GUIDELINE));
        for items in inputs(&row) {
            let ir = body(&items, false);
            assert!(ir.contains("call ptr @imre_str_join("), "{items}");
            assert!(!ir.contains(" x { ptr, i64 }]"), "{items}");
        }
    }

    #[test]
    fn fuse_decimal_conversion_of_the_loop_binding() {
        for (items, expected) in [
            ("[str(n) for n in data]", Some("ints")),
            ("str(n) for n in range(i)", Some("int_range")),
            ("map(str, range(i))", Some("int_range")),
            ("[str(n) for n in range(i, -1, -1)]", Some("int_range")),
            ("str(n) for n in range(2, 7, i)", None),
            ("str(n) for n in data if n", None),
            ("str(i) for n in data", None),
            ("str(data.pop()) for n in data", None),
            ("str(n) for n in data for m in data", None),
        ] {
            for plain_native in [false, true] {
                let llvm = body(items, plain_native);
                for name in ["ints", "int_range"] {
                    assert_eq!(
                        llvm.contains(&format!("call ptr @imre_str_join_{name}(")),
                        !plain_native && expected == Some(name),
                        "{items}"
                    );
                }
            }
        }
    }
}
