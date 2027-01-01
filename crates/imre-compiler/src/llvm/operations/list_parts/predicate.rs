//! Analyze a leaf predicate that sums a function of each row length.
//! No list or row may be observed in any other way. A bounded sequence
//! of integer operations suffices for the speculative calculation.
use super::{Binary, Builtin, Emitter, Expr, ExprKind, Type};
use crate::ir::{CallArgs, Function, Statement};
use ruff_python_ast::CmpOp;

#[derive(Clone, Copy)]
pub(super) enum Input {
    Local(usize),
    Literal(i32),
}

impl Input {
    pub(super) fn parse(value: &Expr) -> Option<Self> {
        if value.ty != Type::Int {
            return None;
        }
        if let ExprKind::Local(i) = value.kind {
            Some(Self::Local(i))
        } else {
            Some(Self::Literal(
                value.tagged_integer_literal()?.try_into().ok()?,
            ))
        }
    }

    pub(super) fn emit(self, code: &mut Emitter<'_, '_>, slow: &str) -> String {
        let Self::Local(slot) = self else {
            let Self::Literal(n) = self else {
                unreachable!()
            };
            return n.to_string();
        };
        let word = code.borrow_slot(slot).operand;
        let tagged = code.instruction(format!("trunc i64 {word} to i1"));
        let raw = code.instruction(format!("ashr i64 {word}, 1"));
        let biased = code.instruction(format!("add nsw i64 {raw}, 2147483648"));
        let small = code.instruction(format!("icmp ult i64 {biased}, 4294967296"));
        let valid = code.instruction(format!("and i1 {tagged}, {small}"));
        guard(code, valid, slow);
        raw
    }
}

pub(super) fn guard(code: &mut Emitter<'_, '_>, condition: String, slow: &str) {
    let next = code.label();
    code.branch(&condition, &next, slow);
    code.start(&next);
}

#[derive(Clone, Copy)]
enum Value {
    Input(usize),
    Literal(i32),
    Width,
    Sum,
    Result(usize),
}

#[derive(Clone, Copy)]
struct Test(&'static str, Value, Value);

struct Terms {
    known: Vec<Option<Value>>,
    row: usize,
    ops: Vec<(&'static str, Value, Value)>,
}

impl Terms {
    fn value(&mut self, expr: &Expr) -> Option<Value> {
        if expr.ty != Type::Int {
            return None;
        }
        match &expr.kind {
            ExprKind::Local(i) => self.known[*i],
            ExprKind::Builtin(Builtin::Len, args) if matches!(args.as_slice(), [v] if local(v, self.row)) => {
                Some(Value::Width)
            }
            // Fold::add enforces a strict signed bound on the entire graph.
            ExprKind::Binary(op, a, b, _)
                if matches!(op.under_no_overflow(), Binary::Add | Binary::Subtract) =>
            {
                let op = op.under_no_overflow();
                let (a, b) = (self.value(a)?, self.value(b)?);
                let id = self.ops.len();
                if id >= 16 {
                    return None;
                }
                self.ops
                    .push((if op == Binary::Add { "add" } else { "sub" }, a, b));
                Some(Value::Result(id))
            }
            _ => Some(Value::Literal(
                expr.tagged_integer_literal()?.try_into().ok()?,
            )),
        }
    }

    fn test(&mut self, expr: &Expr) -> Option<Test> {
        let ExprKind::Compare(args, ops) = &expr.kind else {
            return None;
        };
        let ([x, y], [op]) = (args.as_slice(), ops.as_slice()) else {
            return None;
        };
        let predicate = match op {
            CmpOp::Eq => "eq",
            CmpOp::NotEq => "ne",
            CmpOp::Lt => "slt",
            CmpOp::LtE => "sle",
            CmpOp::Gt => "sgt",
            CmpOp::GtE => "sge",
            _ => return None,
        };
        Some(Test(predicate, self.value(x)?, self.value(y)?))
    }
}

pub(super) fn local(value: &Expr, slot: usize) -> bool {
    matches!(value.kind, ExprKind::Local(i) if i == slot)
}

pub(super) struct Predicate {
    inputs: Vec<Input>,
    initial: Value,
    ops: Vec<(&'static str, Value, Value)>,
    when: Option<Test>,
    delta: Value,
    result: Test,
}

impl Predicate {
    pub(super) fn analyze(f: &Function, args: &CallArgs, slot: usize) -> Option<Self> {
        let (&collection, params) = f.params.split_first()?;
        let (&first, order) = args.order.split_first()?;
        if f.returns != Type::Bool
            || !local(&args.values[first], slot)
            || f.params.len() != args.values.len()
            || params.len() != order.len()
        {
            return None;
        }
        let [
            Statement::Assign(sum, seed),
            Statement::Scope { body, clear },
            Statement::Return(result),
        ] = f.body.as_slice()
        else {
            return None;
        };
        let [
            Statement::Assign(source, input),
            Statement::Assign(cursor, zero),
            Statement::While(test, body, otherwise),
        ] = body.as_slice()
        else {
            return None;
        };
        let [
            Statement::Assign(row, item),
            Statement::Assign(advance, next),
            steps @ ..,
        ] = body.as_slice()
        else {
            return None;
        };
        let ExprKind::Builtin(Builtin::SequenceGetInBounds, get) = &item.kind else {
            return None;
        };
        if !local(input, collection)
            || zero.tagged_integer_literal() != Some(0)
            || !test.tests_index_before_len(*source, *cursor)
            || clear != &[*source, *cursor]
            || !otherwise.is_empty()
            || advance != cursor
            || next.local_integer_offset() != Some((*cursor, 1))
            || !matches!(get.as_slice(), [a,b] if local(a,*source) && local(b,*cursor))
            || item.ty != Type::ListInt
            || f.params
                .iter()
                .any(|p| [source, cursor, row, sum].contains(&p))
            || cursor == sum
            || source == &collection
        {
            return None;
        }
        let mut terms = Terms {
            known: vec![None; f.locals.len()],
            row: *row,
            ops: Vec::new(),
        };
        let mut inputs = Vec::new();
        for (&p, &at) in params.iter().zip(order) {
            terms.known[p] = Some(Value::Input(inputs.len()));
            inputs.push(Input::parse(&args.values[at])?);
        }
        let initial = terms.value(seed)?;
        if !matches!(initial, Value::Literal(_) | Value::Input(_)) {
            return None;
        }
        // Locals assigned in the loop are fresh on every iteration. The
        // accumulator can be used only by the single terminal update.
        let (update, bindings) = steps.split_last()?;
        for bind in bindings {
            let Statement::Assign(i, value) = bind else {
                return None;
            };
            if f.params.contains(i)
                || [*cursor, *sum, *row, *source].contains(i)
                || terms.known[*i].is_some()
            {
                return None;
            }
            let bound = terms.value(value)?;
            terms.known[*i] = Some(bound);
        }
        let (when, update) = if let Statement::If(test, yes, no) = update {
            let ([update], []) = (yes.as_slice(), no.as_slice()) else {
                return None;
            };
            (Some(terms.test(test)?), update)
        } else {
            (None, update)
        };
        let Statement::Assign(target, value) = update else {
            return None;
        };
        let ExprKind::Binary(op, a, b, _) = &value.kind else {
            return None;
        };
        if op.under_no_overflow() != Binary::Add || target != sum {
            return None;
        }
        let delta = terms.value(if local(a, *sum) {
            b
        } else if local(b, *sum) {
            a
        } else {
            return None;
        })?;
        let ops = std::mem::take(&mut terms.ops);
        for slot in 0..terms.known.len() {
            if !f.params.contains(&slot) {
                terms.known[slot] = None;
            }
        }
        terms.known[*sum] = Some(Value::Sum);
        let result = terms.test(result)?;
        let scalar = |v| matches!(v, Value::Input(_) | Value::Literal(_) | Value::Sum);
        if !scalar(result.1) || !scalar(result.2) {
            return None;
        }
        Some(Self {
            inputs,
            initial,
            ops,
            when,
            delta,
            result,
        })
    }

    pub(super) fn begin<'a>(&'a self, code: &mut Emitter<'_, '_>, slow: &str) -> Fold<'a> {
        let inputs = self.inputs.iter().map(|v| v.emit(code, slow)).collect();
        let fold = Fold {
            predicate: self,
            inputs,
            sum: code.entry_alloca("i64"),
        };
        let initial = fold.operand(self.initial, "", "", &[]);
        code.line(format!("store i64 {initial}, ptr {}", fold.sum));
        fold
    }
}

pub(super) struct Fold<'a> {
    predicate: &'a Predicate,
    inputs: Vec<String>,
    sum: String,
}

impl Fold<'_> {
    fn operand(&self, value: Value, width: &str, sum: &str, results: &[String]) -> String {
        match value {
            Value::Input(i) => self.inputs[i].clone(),
            Value::Literal(n) => n.to_string(),
            Value::Sum => sum.into(),
            Value::Width => width.into(),
            Value::Result(i) => results[i].clone(),
        }
    }

    pub(super) fn add(&self, code: &mut Emitter<'_, '_>, width: &str) {
        // Inputs and lengths fit 32 bits. Even 16 successive doublings
        // and 16 pieces of up to 64 rows yield a sum strictly below 2^58.
        let mut values = Vec::new();
        for &(op, x, y) in &self.predicate.ops {
            let a = self.operand(x, width, "", &values);
            let b = self.operand(y, width, "", &values);
            values.push(code.instruction(format!("{op} nsw i64 {a}, {b}")));
        }
        let value = |v| self.operand(v, width, "", &values);
        let mut delta = value(self.predicate.delta);
        if let Some(Test(op, x, y)) = self.predicate.when {
            let (a, b) = (value(x), value(y));
            let yes = code.instruction(format!("icmp {op} i64 {a}, {b}"));
            delta = code.instruction(format!("select i1 {yes}, i64 {delta}, i64 0"));
        }
        let old = code.instruction(format!("load i64, ptr {}", self.sum));
        let next = code.instruction(format!("add nsw i64 {old}, {delta}"));
        code.line(format!("store i64 {next}, ptr {}", self.sum));
    }

    pub(super) fn finish(&self, code: &mut Emitter<'_, '_>) -> String {
        let Test(op, x, y) = self.predicate.result;
        let sum = code.instruction(format!("load i64, ptr {}", self.sum));
        let a = self.operand(x, "", &sum, &[]);
        let b = self.operand(y, "", &sum, &[]);
        code.instruction(format!("icmp {op} i64 {a}, {b}"))
    }
}
