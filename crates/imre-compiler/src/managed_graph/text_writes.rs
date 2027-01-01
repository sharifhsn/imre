//! Streaming text-write lowering and FormatJoin-aware write forwarding.
use super::*;

impl<'a> Body<'a> {
    pub(super) fn write_int_call(
        &mut self,
        stream: Value,
        val: Value,
        prefix: Option<&str>,
        lf: bool,
    ) -> Node {
        let stream_node = self.value_as(stream, OBJ);
        if let Some(pre) = prefix {
            let pre_node = self.text(pre);
            if val.ty == I64 {
                let name = if lf {
                    "WritePrefixInt64Lf"
                } else {
                    "WritePrefixInt64"
                };
                self.raw(
                    name,
                    &[OBJ, OBJ, I64],
                    OBJ,
                    vec![stream_node, pre_node, val.node],
                )
            } else {
                let py_int = self.py_int_type();
                let int_node = self.value_as(val, py_int);
                let name = if lf {
                    "WritePrefixPyIntLf"
                } else {
                    "WritePrefixPyInt"
                };
                self.raw(
                    name,
                    &[OBJ, OBJ, py_int],
                    OBJ,
                    vec![stream_node, pre_node, int_node],
                )
            }
        } else if val.ty == I64 {
            let name = if lf { "WriteInt64Lf" } else { "WriteInt64" };
            self.raw(name, &[OBJ, I64], OBJ, vec![stream_node, val.node])
        } else if val.ty == self.py_int_type() {
            let py_int = self.py_int_type();
            let name = if lf { "WritePyIntLf" } else { "WritePyInt" };
            self.raw(name, &[OBJ, py_int], OBJ, vec![stream_node, val.node])
        } else if lf {
            let py_int = self.py_int_type();
            let int_node = self.value_as(val, py_int);
            self.raw(
                "WritePyIntLf",
                &[OBJ, py_int],
                OBJ,
                vec![stream_node, int_node],
            )
        } else {
            let obj = self.value_as(val, OBJ);
            self.raw("WriteValue", &[OBJ, OBJ], OBJ, vec![stream_node, obj])
        }
    }
    pub(super) fn emit_discarded_text_write(
        &mut self,
        stream_expr: &Expr,
        text_expr: &Expr,
        flow: Flow,
    ) -> Result<()> {
        let mut raw = Vec::new();
        collect_write_exprs(text_expr, &mut raw);
        let can_stream = raw.len() == 1 || raw[1..].iter().all(|e| is_inline_expr(e));
        if !can_stream {
            let [stream, text] = self.eval_pair(stream_expr, text_expr, flow)?;
            let status = self.primitive_values("WriteVoid", &[stream, text], OBJ);
            self.checked_null_ok(status, flow);
            return Ok(());
        }
        let mut parts: Vec<WritePart<'_>> = Vec::with_capacity(raw.len());
        for leaf in raw {
            let part = match &leaf.kind {
                E::Str(s) => {
                    if s.is_empty() {
                        continue;
                    }
                    WritePart::Literal(s.clone())
                }
                E::Builtin(Builtin::Str(_) | Builtin::FormatField(_), args)
                    if let [arg] = args.as_slice() =>
                {
                    if arg.ty == ir::Type::Int {
                        WritePart::Int(arg)
                    } else if arg.ty == ir::Type::Str {
                        WritePart::Text(arg)
                    } else {
                        WritePart::Value(arg)
                    }
                }
                _ => WritePart::Text(leaf),
            };
            match (parts.last_mut(), part) {
                (Some(WritePart::Literal(prev)), WritePart::Literal(next)) => {
                    prev.push_str(&next);
                }
                (Some(prev @ WritePart::Literal(_)), WritePart::Text(expr)) => {
                    let prefix = match std::mem::replace(prev, WritePart::Text(expr)) {
                        WritePart::Literal(s) => s,
                        _ => unreachable!(),
                    };
                    *prev = WritePart::PrefixText(prefix, expr);
                }
                (Some(prev @ WritePart::Literal(_)), WritePart::Int(expr)) => {
                    let prefix = match std::mem::replace(prev, WritePart::Int(expr)) {
                        WritePart::Literal(s) => s,
                        _ => unreachable!(),
                    };
                    *prev = WritePart::PrefixInt(prefix, expr);
                }
                (Some(prev @ WritePart::Text(_)), WritePart::Literal(next)) if next == "\n" => {
                    if let WritePart::Text(expr) = *prev {
                        *prev = WritePart::TextLf(expr);
                    }
                }
                (Some(prev @ WritePart::PrefixText(..)), WritePart::Literal(next))
                    if next == "\n" =>
                {
                    let (prefix, expr) =
                        match std::mem::replace(prev, WritePart::Literal(String::new())) {
                            WritePart::PrefixText(s, e) => (s, e),
                            _ => unreachable!(),
                        };
                    *prev = WritePart::PrefixTextLf(prefix, expr);
                }
                (Some(prev @ WritePart::Int(_)), WritePart::Literal(next)) if next == "\n" => {
                    if let WritePart::Int(expr) = *prev {
                        *prev = WritePart::IntLf(expr);
                    }
                }
                (Some(prev @ WritePart::PrefixInt(..)), WritePart::Literal(next))
                    if next == "\n" =>
                {
                    let (prefix, expr) =
                        match std::mem::replace(prev, WritePart::Literal(String::new())) {
                            WritePart::PrefixInt(s, e) => (s, e),
                            _ => unreachable!(),
                        };
                    *prev = WritePart::PrefixIntLf(prefix, expr);
                }
                (_, next) => parts.push(next),
            }
        }
        if parts.is_empty() {
            parts.push(WritePart::Literal(String::new()));
        }
        if let [single] = parts.as_slice() {
            let status = match single {
                WritePart::Literal(s) => {
                    let stream = self.eval(stream_expr, flow)?;
                    let text = self.string_value(s);
                    self.primitive_values("WriteVoid", &[stream, text], OBJ)
                }
                WritePart::Text(expr) => {
                    let [stream, text] = self.eval_pair(stream_expr, expr, flow)?;
                    self.primitive_values("WriteVoid", &[stream, text], OBJ)
                }
                WritePart::TextLf(expr) => {
                    let [stream, text] = self.eval_pair(stream_expr, expr, flow)?;
                    self.primitive_values("WriteTextLf", &[stream, text], OBJ)
                }
                WritePart::PrefixText(prefix, expr) => {
                    let [stream, text] = self.eval_pair(stream_expr, expr, flow)?;
                    let pre = self.string_value(prefix);
                    self.primitive_values("WriteText2", &[stream, pre, text], OBJ)
                }
                WritePart::PrefixTextLf(prefix, expr) => {
                    let [stream, text] = self.eval_pair(stream_expr, expr, flow)?;
                    let pre = self.string_value(prefix);
                    self.primitive_values("WriteText2Lf", &[stream, pre, text], OBJ)
                }
                WritePart::Int(expr) => {
                    let [stream, val] = self.eval_pair(stream_expr, expr, flow)?;
                    self.write_int_call(stream, val, None, false)
                }
                WritePart::IntLf(expr) => {
                    let [stream, val] = self.eval_pair(stream_expr, expr, flow)?;
                    self.write_int_call(stream, val, None, true)
                }
                WritePart::PrefixInt(prefix, expr) => {
                    let [stream, val] = self.eval_pair(stream_expr, expr, flow)?;
                    self.write_int_call(stream, val, Some(prefix), false)
                }
                WritePart::PrefixIntLf(prefix, expr) => {
                    let [stream, val] = self.eval_pair(stream_expr, expr, flow)?;
                    self.write_int_call(stream, val, Some(prefix), true)
                }
                WritePart::Value(expr) => {
                    let [stream, val] = self.eval_pair(stream_expr, expr, flow)?;
                    self.primitive_values("WriteValue", &[stream, val], OBJ)
                }
            };
            self.checked_null_ok(status, flow);
            return Ok(());
        }
        // Coalesce adjacent text/int write fragments into general 2-value calls so
        // multi-part f-string / FormatJoin writes cut try/catch & failure-branch
        // overhead in half for any part count or type combination.
        let mut ops: Vec<WriteOp<'_>> = Vec::with_capacity(parts.len());
        let mut idx = 0;
        while idx < parts.len() {
            if idx + 1 < parts.len() {
                if let (Some((p0, a0, lf0)), Some((p1, a1, lf1))) =
                    (as_pair_atom(&parts[idx]), as_pair_atom(&parts[idx + 1]))
                {
                    let mid = if lf0 {
                        let mut s = String::with_capacity(1 + p1.len());
                        s.push('\n');
                        s.push_str(p1);
                        s
                    } else {
                        p1.to_string()
                    };
                    let mut suffix = if lf1 { "\n".to_string() } else { String::new() };
                    idx += 2;
                    if idx < parts.len() {
                        if let WritePart::Literal(lit) = &parts[idx] {
                            suffix.push_str(lit);
                            idx += 1;
                        }
                    }
                    ops.push(WriteOp::Pair {
                        p0: p0.to_string(),
                        a0,
                        p1: mid,
                        a1,
                        suffix,
                    });
                    continue;
                }
            }
            ops.push(WriteOp::Single(&parts[idx]));
            idx += 1;
        }
        let stream = self.eval(stream_expr, flow)?;
        if let [op] = ops.as_slice() {
            let stream = self.materialize(stream);
            let status = self.emit_write_op(stream, op, flow)?;
            self.checked_null_ok(status, flow);
            return Ok(());
        }
        let stream = self.materialize(stream);
        let status_slot = self.slot(OBJ);
        let bad = self.block();
        let done = self.block();
        for (i, op) in ops.iter().enumerate() {
            let status = self.emit_write_op(stream, op, flow)?;
            self.store(status_slot, status);
            let loaded = self.asm.ld_loc(status_slot);
            let null = self.none();
            let is_null = self.asm.alloc_node(CILNode::BinOp(loaded, null, BinOp::Eq));
            if i + 1 == ops.len() {
                self.branch(is_null, done, bad);
            } else {
                let next = self.block();
                self.branch(is_null, next, bad);
                self.current = Some(next);
            }
        }
        self.current = Some(bad);
        self.fail_from(status_slot, flow);
        self.current = Some(done);
        Ok(())
    }

    fn emit_write_op(&mut self, stream: Value, op: &WriteOp<'_>, flow: Flow) -> Result<Node> {
        match op {
            WriteOp::Single(part) => Ok(match part {
                WritePart::Literal(s) => {
                    let text = self.string_value(s);
                    self.primitive_values("WriteVoid", &[stream, text], OBJ)
                }
                WritePart::Text(expr) => {
                    let val = self.eval(expr, flow)?;
                    self.primitive_values("WriteVoid", &[stream, val], OBJ)
                }
                WritePart::TextLf(expr) => {
                    let val = self.eval(expr, flow)?;
                    self.primitive_values("WriteTextLf", &[stream, val], OBJ)
                }
                WritePart::PrefixText(prefix, expr) => {
                    let pre = self.string_value(prefix);
                    let val = self.eval(expr, flow)?;
                    self.primitive_values("WriteText2", &[stream, pre, val], OBJ)
                }
                WritePart::PrefixTextLf(prefix, expr) => {
                    let pre = self.string_value(prefix);
                    let val = self.eval(expr, flow)?;
                    self.primitive_values("WriteText2Lf", &[stream, pre, val], OBJ)
                }
                WritePart::Int(expr) => {
                    let val = self.eval(expr, flow)?;
                    self.write_int_call(stream, val, None, false)
                }
                WritePart::IntLf(expr) => {
                    let val = self.eval(expr, flow)?;
                    self.write_int_call(stream, val, None, true)
                }
                WritePart::PrefixInt(prefix, expr) => {
                    let val = self.eval(expr, flow)?;
                    self.write_int_call(stream, val, Some(prefix), false)
                }
                WritePart::PrefixIntLf(prefix, expr) => {
                    let val = self.eval(expr, flow)?;
                    self.write_int_call(stream, val, Some(prefix), true)
                }
                WritePart::Value(expr) => {
                    let val = self.eval(expr, flow)?;
                    self.primitive_values("WriteValue", &[stream, val], OBJ)
                }
            }),
            WriteOp::Pair {
                p0,
                a0,
                p1,
                a1,
                suffix,
            } => {
                let v0 = self.eval(a0.expr(), flow)?;
                let v0 = self.materialize(v0);
                let v1 = self.eval(a1.expr(), flow)?;
                let py_int = self.py_int_type();
                let (name, t0, t1) = match (a0, a1) {
                    (PairAtom::Int(_), PairAtom::Int(_)) => ("WritePairII", py_int, py_int),
                    (PairAtom::Int(_), PairAtom::Text(_)) => ("WritePairIT", py_int, OBJ),
                    (PairAtom::Text(_), PairAtom::Int(_)) => ("WritePairTI", OBJ, py_int),
                    (PairAtom::Text(_), PairAtom::Text(_)) => ("WritePairTT", OBJ, OBJ),
                };
                let args = vec![
                    self.value_as(stream, OBJ),
                    self.text(p0),
                    self.value_as(v0, t0),
                    self.text(p1),
                    self.value_as(v1, t1),
                    self.text(suffix),
                ];
                Ok(self.raw(name, &[OBJ, OBJ, t0, OBJ, t1, OBJ], OBJ, args))
            }
        }
    }
}

#[derive(Clone, Copy)]
enum PairAtom<'a> {
    Int(&'a Expr),
    Text(&'a Expr),
}

impl<'a> PairAtom<'a> {
    fn expr(self) -> &'a Expr {
        match self {
            PairAtom::Int(e) | PairAtom::Text(e) => e,
        }
    }
}

enum WriteOp<'a> {
    Single(&'a WritePart<'a>),
    Pair {
        p0: String,
        a0: PairAtom<'a>,
        p1: String,
        a1: PairAtom<'a>,
        suffix: String,
    },
}

fn as_pair_atom<'a>(part: &'a WritePart<'a>) -> Option<(&'a str, PairAtom<'a>, bool)> {
    match part {
        WritePart::Int(e) => Some(("", PairAtom::Int(e), false)),
        WritePart::IntLf(e) => Some(("", PairAtom::Int(e), true)),
        WritePart::PrefixInt(p, e) => Some((p.as_str(), PairAtom::Int(e), false)),
        WritePart::PrefixIntLf(p, e) => Some((p.as_str(), PairAtom::Int(e), true)),
        WritePart::Text(e) => Some(("", PairAtom::Text(e), false)),
        WritePart::TextLf(e) => Some(("", PairAtom::Text(e), true)),
        WritePart::PrefixText(p, e) => Some((p.as_str(), PairAtom::Text(e), false)),
        WritePart::PrefixTextLf(p, e) => Some((p.as_str(), PairAtom::Text(e), true)),
        WritePart::Literal(_) | WritePart::Value(_) => None,
    }
}

enum WritePart<'a> {
    Literal(String),
    Text(&'a Expr),
    TextLf(&'a Expr),
    PrefixText(String, &'a Expr),
    PrefixTextLf(String, &'a Expr),
    Int(&'a Expr),
    IntLf(&'a Expr),
    PrefixInt(String, &'a Expr),
    PrefixIntLf(String, &'a Expr),
    Value(&'a Expr),
}

fn collect_write_exprs<'a>(expr: &'a Expr, out: &mut Vec<&'a Expr>) {
    let inner = expr;
    match &inner.kind {
        E::Builtin(Builtin::FormatJoin, parts) => {
            for part in parts {
                collect_write_exprs(part, out);
            }
        }
        E::Binary(ir::Binary::Add, left, right, ..)
            if inner.ty == ir::Type::Str
                && left.ty == ir::Type::Str
                && right.ty == ir::Type::Str =>
        {
            collect_write_exprs(left, out);
            collect_write_exprs(right, out);
        }
        _ => out.push(inner),
    }
}

struct TextWriteWrapper {
    file_parameter: usize,
    suffix: Option<String>,
}

/// Forward discarded calls to thin `TextIO.write` wrappers (supporting both `+`
/// and f-string `FormatJoin`) directly into `Builtin::TextWrite` so streaming
/// write lowering can format fragments without intermediate string allocations.
pub(super) fn forward_text_writes(module: &mut ir::Module) {
    let wrappers: Vec<_> = module
        .functions
        .iter()
        .enumerate()
        .map(|(id, function)| {
            if module.source_frames.get(id).is_some_and(Option::is_some) {
                None
            } else {
                match_text_write_wrapper(function)
            }
        })
        .collect();
    if !wrappers.iter().any(Option::is_some) {
        return;
    }
    for function in module.functions.iter_mut().chain([&mut module.entry]) {
        ir::rewrite_statements(&mut function.body, &mut |stmt| {
            let S::Expr(call) = stmt else {
                return;
            };
            let E::Call(id, args) = &mut call.kind else {
                return;
            };
            let Some(wrapper) = &wrappers[*id] else {
                return;
            };
            if args.values.len() != 2 || args.order[wrapper.file_parameter] != 0 {
                return;
            }
            let text_arg = &args.values[1];
            if !(text_arg.is_string_concat() || matches!(text_arg.kind, E::Str(_))) {
                return;
            }
            let mut values = std::mem::take(&mut args.values);
            if let Some(suffix) = &wrapper.suffix {
                let text = values.pop().unwrap();
                values.push(Expr {
                    ty: ir::Type::Str,
                    kind: E::Binary(
                        ir::Binary::Add,
                        Box::new(text),
                        Box::new(Expr {
                            ty: ir::Type::Str,
                            kind: E::Str(suffix.clone()),
                        }),
                        None,
                    ),
                });
            }
            *call = Expr {
                ty: ir::Type::Int,
                kind: E::Builtin(Builtin::TextWrite, values),
            };
        });
    }
}

fn match_text_write_wrapper(function: &ir::Function) -> Option<TextWriteWrapper> {
    if function.params.len() != 2 || function.returns != ir::Type::None {
        return None;
    }
    let body = match function.body.as_slice() {
        [body @ .., S::Return(Expr { kind: E::None, .. })] => body,
        body => body,
    };
    let [S::Expr(expr)] = body else {
        return None;
    };
    let E::Builtin(Builtin::TextWrite, args) = &expr.kind else {
        return None;
    };
    let [file, text] = args.as_slice() else {
        return None;
    };
    let E::Local(file_slot) = file.kind else {
        return None;
    };
    let (value_slot, suffix) = match_wrapped_text(text, &function.locals)?;
    let file_parameter = function.params.iter().position(|&slot| slot == file_slot)?;
    (function.params[1 - file_parameter] == value_slot).then_some(TextWriteWrapper {
        file_parameter,
        suffix,
    })
}

fn match_wrapped_text(expr: &Expr, locals: &[ir::Type]) -> Option<(usize, Option<String>)> {
    let inner = expr;
    if let Some(slot) = str_local_slot(inner, locals) {
        return Some((slot, None));
    }
    if let Some((left, right)) = inner.string_addends()
        && let E::Str(suffix) = &right.kind
        && let Some(slot) = str_local_slot(left, locals)
    {
        return Some((slot, Some(suffix.clone())));
    }
    if let E::Builtin(Builtin::FormatJoin, parts) = &inner.kind
        && let [left, right] = parts.as_slice()
        && let E::Str(suffix) = &right.kind
        && let Some(slot) = str_local_slot(left, locals)
    {
        return Some((slot, Some(suffix.clone())));
    }
    None
}

fn str_local_slot(expr: &Expr, locals: &[ir::Type]) -> Option<usize> {
    match &expr.kind {
        E::Local(slot) if locals[*slot] == ir::Type::Str => Some(*slot),
        E::Builtin(Builtin::Str(_) | Builtin::FormatField(_), args)
            if let [arg] = args.as_slice()
                && arg.ty == ir::Type::Str =>
        {
            match arg.kind {
                E::Local(slot) if locals[slot] == ir::Type::Str => Some(slot),
                _ => None,
            }
        }
        _ => None,
    }
}
