//! Fuse a private fill, independent maps and a left fold over floating records.
//!
//! The checked program creates distinct objects, mutates each in isolation,
//! then consumes them in order. Only the accumulator ever leaves the function.
//! Speculate with scalar fields and materialize that one object on success.
//! A failed arithmetic guard or pending interrupt retries the original code,
//! which retains the order of constructors, methods and exceptions.

use super::{
    Binary, Builtin, CmpOp, Completion, Emitter, Expr, ExprKind, Function, Module, Statement, Type,
    Value, body::FunctionBody,
};
use crate::reductions::float_records::{Plan, local};

fn guard(ir: &mut FunctionBody, test: String) {
    let passed = ir.instruction(test);
    let next = ir.label();
    ir.conditional(&passed, &next, "retry", Some(true));
    ir.start(&next);
}

fn calculate(ir: &mut FunctionBody, op: Binary, a: &str, b: &str) -> Option<String> {
    let code = match op {
        Binary::Add => "fadd",
        Binary::Subtract => "fsub",
        Binary::Multiply => "fmul",
        Binary::Divide => {
            guard(ir, format!("fcmp one double {b}, 0.0"));
            "fdiv"
        }
        _ => return None,
    };
    Some(ir.instruction(format!("{code} double {a}, {b}")))
}

/// Each method starts with fresh scalar bindings. Its only writable object
/// is the receiver. Reads of fields absent at this point reject the plan.
struct Frame<'a> {
    ir: &'a mut FunctionBody,
    receiver: usize,
    fields: Vec<Option<String>>,
    input: Option<(usize, &'a [String])>,
    index: Option<(usize, &'a str)>,
    locals: Vec<Option<String>>,
}

impl Frame<'_> {
    fn number(&mut self, expr: &Expr) -> Option<String> {
        if expr.ty == Type::Int {
            if let Some((index, value)) = self.index
                && local(expr, index)
            {
                return Some(value.to_owned());
            }
            let x = expr.tagged_integer_literal()?;
            return (x.unsigned_abs() <= (1 << 53))
                .then(|| format!("0x{:016X}", (x as f64).to_bits()));
        }
        if expr.ty != Type::Float {
            return None;
        }
        match &expr.kind {
            ExprKind::Float(value) => Some(format!("0x{:016X}", value.to_bits())),
            ExprKind::Local(slot) => self.locals[*slot].clone(),
            ExprKind::Scope { body, value, clear } if body.is_empty() => {
                let result = self.number(value)?;
                for &slot in clear {
                    self.locals[slot] = None;
                }
                Some(result)
            }
            ExprKind::Field(object, field) if local(object, self.receiver) => {
                self.fields.get(*field)?.clone()
            }
            ExprKind::Field(object, field) => {
                let (slot, fields) = self.input?;
                if !local(object, slot) {
                    return None;
                }
                fields.get(*field).cloned()
            }
            ExprKind::Binary(op, left, right, _) => {
                let a = self.number(left)?;
                let b = self.number(right)?;
                calculate(self.ir, *op, &a, &b)
            }
            ExprKind::Conditional(test, yes, no) => {
                let ExprKind::Compare(args, ops) = &test.kind else {
                    return None;
                };
                let [left, right] = args.as_slice() else {
                    return None;
                };
                if left.ty != Type::Float || right.ty != Type::Float {
                    return None;
                }
                let cmp = match ops.as_slice() {
                    [CmpOp::Gt] => "ogt",
                    [CmpOp::GtE] => "oge",
                    [CmpOp::Lt] => "olt",
                    [CmpOp::LtE] => "ole",
                    _ => return None,
                };
                let a = self.number(left)?;
                let b = self.number(right)?;
                let test = self.ir.instruction(format!("fcmp {cmp} double {a}, {b}"));
                // Both candidates must be read-only. A guard on the unused
                // arm can only cause a conservative retry.
                let a = self.number(yes)?;
                let b = self.number(no)?;
                Some(
                    self.ir
                        .instruction(format!("select i1 {test}, double {a}, double {b}")),
                )
            }
            ExprKind::Builtin(op, args) => {
                let [arg] = args.as_slice() else { return None };
                let value = self.number(arg)?;
                let name = match op {
                    Builtin::Float(_) => return Some(value),
                    Builtin::FloatUnary("imre_float_sqrt") => {
                        guard(self.ir, format!("fcmp oge double {value}, 0.0"));
                        "sqrt"
                    }
                    Builtin::FloatUnary(name @ ("imre_float_sin" | "imre_float_cos")) => {
                        let abs = self
                            .ir
                            .instruction(format!("call double @llvm.fabs.f64(double {value})"));
                        guard(
                            self.ir,
                            format!("fcmp olt double {abs}, 0x7FF0000000000000"),
                        );
                        if *name == "imre_float_sin" {
                            "sin"
                        } else {
                            "cos"
                        }
                    }
                    _ => return None,
                };
                Some(
                    self.ir
                        .instruction(format!("call double @llvm.{name}.f64(double {value})")),
                )
            }
            _ => None,
        }
    }

    fn statements(&mut self, body: &[Statement]) -> Option<()> {
        for statement in body {
            match statement {
                Statement::Assign(slot, value) if value.ty == Type::Float => {
                    let number = self.number(value)?;
                    self.locals[*slot] = Some(number);
                }
                Statement::Clear(slot) => self.locals[*slot] = None,
                Statement::Scope { body, clear } => {
                    self.statements(body)?;
                    for &slot in clear {
                        self.locals[slot] = None;
                    }
                }
                Statement::SetField(dst, field, value) if local(dst, self.receiver) => {
                    let number = self.number(value)?;
                    *self.fields.get_mut(*field)? = Some(number);
                }
                Statement::AugmentField(dst, field, op, value) if local(dst, self.receiver) => {
                    let a = self.fields.get(*field)?.clone()?;
                    let b = self.number(value)?;
                    self.fields[*field] = Some(calculate(self.ir, *op, &a, &b)?);
                }
                _ => return None,
            }
        }
        Some(())
    }
}

enum Argument<'a> {
    Index(&'a str),
    Record(&'a [String]),
    None,
}

fn invoke(
    ir: &mut FunctionBody,
    function: &Function,
    ty: Type,
    fields: Vec<Option<String>>,
    argument: Argument<'_>,
) -> Option<Vec<String>> {
    let (&receiver, params) = function.params.split_first()?;
    if function.locals[receiver] != ty {
        return None;
    }
    let mut frame = Frame {
        ir,
        receiver,
        fields,
        input: None,
        index: None,
        locals: vec![None; function.locals.len()],
    };
    let mut body = function.body.as_slice();
    match (argument, params) {
        (Argument::Index(value), &[slot]) if function.locals[slot] == Type::Int => {
            frame.index = Some((slot, value));
        }
        (Argument::Record(values), &[slot]) if function.locals[slot] == ty => {
            frame.input = Some((slot, values));
            let (Statement::Return(result), steps) = body.split_last()? else {
                return None;
            };
            if !local(result, receiver) {
                return None;
            }
            body = steps;
        }
        (Argument::None, []) => {}
        _ => return None,
    }
    frame.statements(body)?;
    frame.fields.into_iter().collect()
}

fn store_result(ir: &mut FunctionBody, slots: &[String], fields: &[String]) {
    for (slot, value) in slots.iter().zip(fields) {
        ir.line(format!("store double {value}, ptr {slot}"));
    }
}

impl Plan {
    fn build(&self, module: &Module, ty: Type) -> Option<FunctionBody> {
        let mut ir = FunctionBody::new("entry", "retry");
        ir.entry_slot("%cursor", "i64", Some("0"));
        let slots: Vec<_> = (0..self.width)
            .map(|i| ir.instruction(format!("getelementptr double, ptr %result, i64 {i}")))
            .collect();
        ir.jump("element");
        ir.start("element");
        let signal = ir.instruction("load atomic i8, ptr @imre_signal_tripped monotonic, align 1");
        guard(&mut ir, format!("icmp eq i8 {signal}, 0"));
        let i = ir.instruction("load i64, ptr %cursor");
        let index = ir.instruction(format!("sitofp i64 {i} to double"));
        let mut row = invoke(
            &mut ir,
            &module.functions[self.construct],
            ty,
            vec![None; self.width],
            Argument::Index(&index),
        )?;
        for &method in &self.maps {
            row = invoke(
                &mut ir,
                &module.functions[method],
                ty,
                row.into_iter().map(Some).collect(),
                Argument::None,
            )?;
        }
        let seed = ir.instruction(format!("icmp eq i64 {i}, 0"));
        ir.branch(&seed, "seed", "combine");
        ir.start("seed");
        store_result(&mut ir, &slots, &row);
        ir.jump("advance");
        ir.start("combine");
        let accumulator = slots
            .iter()
            .map(|slot| Some(ir.instruction(format!("load double, ptr {slot}"))))
            .collect();
        let updated = invoke(
            &mut ir,
            &module.functions[self.fold],
            ty,
            accumulator,
            Argument::Record(&row),
        )?;
        store_result(&mut ir, &slots, &updated);
        ir.jump("advance");
        ir.start("advance");
        let next = ir.instruction(format!("add nuw nsw i64 {i}, 1"));
        ir.line(format!("store i64 {next}, ptr %cursor"));
        let more = ir.instruction(format!("icmp ult i64 {next}, %end"));
        ir.branch(&more, "element", "done");
        ir.start("done");
        ir.end("ret i1 true");
        ir.start("retry");
        ir.end("ret i1 false");
        Some(ir)
    }
}

impl Emitter<'_, '_> {
    pub(super) fn private_float_records(&mut self, f: &Function) {
        if self.plain_native
            || self.uses_threads
            || !self.module.source_frames.is_empty()
            || !self.unobserved_identity
        {
            return;
        }
        let Some(plan) = Plan::analyze(self.module, f) else {
            return;
        };
        let Some(worker) = plan.build(self.module, f.returns) else {
            return;
        };
        let name = self.output.reduction_worker(
            worker,
            "float_record_fold",
            "i1",
            "i64 %end, ptr %result",
        );
        let out = self.entry_alloca(format!("[{} x double]", plan.width));
        let count = self.borrow_slot(plan.count).operand;
        let immediate = self.instruction(format!("trunc i64 {count} to i1"));
        let size = self.instruction(format!("ashr i64 {count}, 1"));
        // Check a positive count and an exactly representable loop index.
        // Empty collections must still raise at the original subscription.
        let last = self.instruction(format!("sub i64 {size}, 1"));
        let range = self.instruction(format!("icmp ult i64 {last}, 9007199254740992"));
        let ready = self.instruction(format!("and i1 {immediate}, {range}"));
        let [attempt, publish, fallback] = std::array::from_fn(|_| self.label());
        self.branch(&ready, &attempt, &fallback);
        self.start(&attempt);
        let ok = self.instruction(format!("call i1 @{name}(i64 {size}, ptr {out})"));
        self.body.conditional(&ok, &publish, &fallback, Some(true));
        self.start(&publish);
        let result = self.record(f.returns);
        for field in 0..plan.width {
            let slot = self.instruction(format!("getelementptr double, ptr {out}, i64 {field}"));
            let value = Value {
                operand: self.instruction(format!("load double, ptr {slot}")),
                ty: Type::Float,
                small_integer: false,
            };
            let pointer = self.field_pointer(&result, field);
            self.write_field(&pointer, &value);
        }
        self.forget(&result);
        self.route(Completion::Return(result));
        self.start(&fallback);
    }
}

#[cfg(test)]
mod tests {
    use crate::{CompileOptions, compile};

    fn workers(source: &str, plain_native: bool) -> usize {
        let options = CompileOptions {
            plain_native,
            ..CompileOptions::default()
        };
        compile(source, &options)
            .unwrap()
            .matches("call i1 @float_record_fold_")
            .count()
    }

    #[test]
    fn only_numeric_private_maps_and_folds_can_stream() {
        let source = include_str!("../../../../tests/fixtures/primitives/float_records.py");
        assert_eq!(workers(source, false), 2);
        assert_eq!(workers(source, true), 0);
        for (original, change) in [
            ("self.y += other.y", "other.y += self.y"),
            (
                "self.x /= factor",
                "print(factor)\n        self.x /= factor",
            ),
            (
                "return reduce_samples(samples)",
                "print(len(samples))\n    return reduce_samples(samples)",
            ),
            ("for row in rows[1:]", "for row in rows[2:]"),
            ("first = rows[0]", "first = rows[-1]"),
            ("first.combine(row)", "row.combine(first)"),
        ] {
            assert_eq!(
                workers(&source.replace(original, change), false),
                1,
                "{change}"
            );
        }
    }
}
