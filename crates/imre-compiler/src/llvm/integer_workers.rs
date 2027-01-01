//! Independent integer min/max reductions over per-iteration scratch lists.
//!
//! A worker is built in isolation. Its only live inputs are signed integers.
//! It can update its own bounded stack storage but cannot call Python, hold
//! owners or publish writes. Every guard failure, including an exhausted
//! inner-loop budget, abandons all results and re-enters the original loop.
//! That loop remains the sole authority for exceptions and their order.
mod division;
mod scan;

use super::{
    Binary, Builtin, CmpOp, Emitter, Expr, ExprKind, Statement, Type, body::FunctionBody, ir,
};
use std::collections::{BTreeMap, BTreeSet};

pub(super) const LOCAL_LIMIT: usize = 128;
const CAPACITY: usize = 64;
const RETRY: i64 = i64::MIN;
const BIAS: i64 = 1 << 62;

#[derive(Clone)]
struct Frame<'a> {
    types: &'a [Type],
    callee: bool,
    defined: BTreeSet<usize>,
    list: Option<usize>,
    // Valid only within a straight-line sequence in the current suite.
    factorial: Option<(usize, String)>,
}

impl<'a> Frame<'a> {
    fn new(types: &'a [Type], callee: bool) -> Self {
        Self {
            types,
            callee,
            defined: BTreeSet::new(),
            list: None,
            factorial: None,
        }
    }

    fn address(&self, slot: usize) -> Option<String> {
        let prefix = if self.callee { "inner" } else { "outer" };
        (self.types[slot] == Type::Int).then(|| format!("%{prefix}{slot}"))
    }

    fn is_list(&self, expr: &Expr) -> bool {
        matches!(expr.kind, ExprKind::Local(slot) if self.list == Some(slot))
    }

    fn clear(&mut self, slots: &[usize]) {
        for slot in slots {
            if self.factorial.as_ref().is_some_and(|(s, _)| s == slot) {
                self.factorial = None;
            }
            self.defined.remove(slot);
            if self.list == Some(*slot) {
                self.list = None;
            }
        }
    }
}

struct Worker {
    ir: FunctionBody,
    captures: BTreeMap<usize, usize>,
    writes: BTreeSet<usize>,
    length: String,
    factorials: bool,
    reciprocals: bool,
}

impl Worker {
    fn guard(&mut self, condition: &str) {
        let next = self.ir.label();
        self.ir.conditional(condition, &next, "retry", Some(true));
        self.ir.start(&next);
    }

    fn scratch(&mut self, ty: &str) -> String {
        let slot = self.ir.name("%tmp");
        self.ir.entry_slot(&slot, ty, None);
        slot
    }

    fn load(&mut self, address: &str) -> String {
        self.ir.instruction(format!("load i64, ptr {address}"))
    }

    fn store(&mut self, address: &str, value: &str) {
        self.ir.line(format!("store i64 {value}, ptr {address}"));
    }

    fn assign(&mut self, frame: &mut Frame<'_>, slot: usize, value: &str) -> Option<()> {
        let address = frame.address(slot)?;
        if frame.factorial.as_ref().is_some_and(|(s, _)| *s == slot) {
            frame.factorial = None;
        }
        frame.defined.insert(slot);
        self.store(&address, value);
        Some(())
    }

    fn prepare_frame(&mut self, frame: &Frame<'_>) -> Option<()> {
        if frame.types.len() > LOCAL_LIMIT {
            return None;
        }
        for slot in 0..frame.types.len() {
            if let Some(address) = frame.address(slot) {
                self.ir.entry_slot(address, "i64", None);
            }
        }
        Some(())
    }

    fn local(&mut self, frame: &Frame<'_>, slot: usize) -> Option<String> {
        let address = frame.address(slot)?;
        if frame.defined.contains(&slot) {
            return Some(self.load(&address));
        }
        // A read before a definite store would be a loop-carried dependence.
        // In the producer there are no free variables at all.
        if frame.callee || self.writes.contains(&slot) {
            return None;
        }
        let next = self.captures.len();
        let index = self.captures.entry(slot).or_insert(next);
        let address = self
            .ir
            .instruction(format!("getelementptr i64, ptr %inputs, i64 {index}"));
        Some(self.load(&address))
    }

    fn offset(&mut self, a: &str, b: &str, subtract: bool) -> String {
        // A sum or difference of two signed 63-bit values always fits i64.
        let op = if subtract { "sub" } else { "add" };
        let result = self.ir.instruction(format!("{op} nsw i64 {a}, {b}"));
        self.guard_integer(&result);
        result
    }

    fn guard_integer(&mut self, result: &str) {
        let biased = self.ir.instruction(format!("add i64 {result}, {BIAS}"));
        let fits = self.ir.instruction(format!("icmp sge i64 {biased}, 0"));
        self.guard(&fits);
    }

    fn item(&mut self, frame: &mut Frame<'_>, list: &Expr, index: &Expr) -> Option<String> {
        if !frame.is_list(list) {
            return None;
        }
        let at = self.expr(frame, index)?;
        let valid = self
            .ir
            .instruction(format!("icmp ult i64 {at}, {}", self.length));
        self.guard(&valid);
        Some(
            self.ir
                .instruction(format!("getelementptr inbounds i64, ptr %data, i64 {at}")),
        )
    }

    fn expr(&mut self, frame: &mut Frame<'_>, value: &Expr) -> Option<String> {
        if value.ty != Type::Int {
            return None;
        }
        if let Some(n) = value.tagged_integer_literal() {
            return Some(n.to_string());
        }
        match &value.kind {
            ExprKind::Local(slot) => self.local(frame, *slot),
            ExprKind::Binary(op, x, y, _) => {
                let a = self.expr(frame, x)?;
                let b = self.expr(frame, y)?;
                // Every intermediate in this private frame is guarded as
                // signed 63-bit. A failed guard retries the entire operation.
                let math = op.under_no_overflow();
                match math {
                    Binary::Add | Binary::Subtract => {
                        Some(self.offset(&a, &b, math == Binary::Subtract))
                    }
                    Binary::FloorDivide | Binary::Modulo => {
                        // Unsigned quotient/remainder agree with Python here.
                        // Keep signed division and zero in the scalar evaluator.
                        let nonnegative = self.ir.instruction(format!("icmp sge i64 {a}, 0"));
                        let positive = self.ir.instruction(format!("icmp sgt i64 {b}, 0"));
                        let valid = self
                            .ir
                            .instruction(format!("and i1 {nonnegative}, {positive}"));
                        self.guard(&valid);
                        if let ExprKind::Local(slot) = y.kind
                            && let Some((source, index)) = &frame.factorial
                            && *source == slot
                        {
                            return Some(self.divide_factorial(&a, &b, index, math));
                        }
                        let op = if math == Binary::Modulo {
                            "urem"
                        } else {
                            "udiv"
                        };
                        Some(self.ir.instruction(format!("{op} i64 {a}, {b}")))
                    }
                    _ => None,
                }
            }
            ExprKind::Builtin(
                Builtin::ListGet(_)
                | Builtin::ListGetStable(_)
                | Builtin::ListGetI32(_)
                | Builtin::ListGetBounded { .. }
                | Builtin::ListGetBoundedInBounds { .. },
                args,
            ) => {
                let [list, at] = args.as_slice() else {
                    return None;
                };
                let address = self.item(frame, list, at)?;
                Some(self.load(&address))
            }
            ExprKind::Builtin(Builtin::Len, args) if matches!(args.as_slice(), [list] if frame.is_list(list)) => {
                Some(self.length.clone())
            }
            ExprKind::Builtin(Builtin::MathFactorial, args) => Some(self.factorial(frame, args)?.0),
            ExprKind::Scope { body, value, clear } if body.is_empty() => {
                let word = self.expr(frame, value)?;
                frame.clear(clear);
                Some(word)
            }
            _ => None,
        }
    }

    fn test(&mut self, frame: &mut Frame<'_>, expr: &Expr) -> Option<String> {
        if let ExprKind::Compare(values, ops) = &expr.kind {
            // The range pass emits a chained bounds check. All operands
            // here are pure, with failed guards returning to the scalar
            // short-circuit path before any visible effects.
            let (first, rest) = values.split_first()?;
            if rest.len() != ops.len() {
                return None;
            }
            let mut a = self.expr(frame, first)?;
            let mut result = None;
            for (value, op) in rest.iter().zip(ops) {
                let b = self.expr(frame, value)?;
                let cmp = match op {
                    CmpOp::Lt => "slt",
                    CmpOp::LtE => "sle",
                    CmpOp::Gt => "sgt",
                    CmpOp::GtE => "sge",
                    CmpOp::Eq => "eq",
                    CmpOp::NotEq => "ne",
                    _ => return None,
                };
                let test = self.ir.instruction(format!("icmp {cmp} i64 {a}, {b}"));
                result = Some(match result {
                    Some(old) => self.ir.instruction(format!("and i1 {old}, {test}")),
                    None => test,
                });
                a = b;
            }
            return result;
        }
        let integer = match &expr.kind {
            ExprKind::Builtin(Builtin::Bool, args) if args.len() == 1 => &args[0],
            _ => expr,
        };
        let value = self.expr(frame, integer)?;
        Some(self.ir.instruction(format!("icmp ne i64 {value}, 0")))
    }

    /// A parallel worker may reach a nonterminating iteration after another
    /// worker has already hit an exception. Bound nested loops per iteration.
    fn consume_step(&mut self) {
        let n = self.load("%fuel");
        let next = self.ir.instruction(format!("sub i64 {n}, 1"));
        let more = self.ir.instruction(format!("icmp ne i64 {next}, 0"));
        self.guard(&more);
        self.store("%fuel", &next);
    }

    fn suite(&mut self, frame: &mut Frame<'_>, statements: &[Statement]) -> Option<()> {
        for statement in statements {
            // A nested loop or branch can redefine a local along another path.
            if !matches!(
                statement,
                Statement::Assign(..) | Statement::SetItem(..) | Statement::AugmentItem(..)
            ) {
                frame.factorial = None;
            }
            match statement {
                Statement::Scope { body, clear } => {
                    self.suite(frame, body)?;
                    frame.clear(clear);
                    frame.factorial = None;
                }
                Statement::Assign(slot, expr) => {
                    if let ExprKind::Builtin(Builtin::MathFactorial, args) = &expr.kind {
                        let (value, index) = self.factorial(frame, args)?;
                        self.assign(frame, *slot, &value)?;
                        frame.factorial = Some((*slot, index));
                    } else {
                        let value = self.expr(frame, expr)?;
                        self.assign(frame, *slot, &value)?;
                    }
                }
                Statement::SetItem(ir::ItemOrder::Assignment, list, index, expr) => {
                    let value = self.expr(frame, expr)?;
                    let address = self.item(frame, list, index)?;
                    self.store(&address, &value);
                }
                Statement::AugmentItem(
                    list,
                    at,
                    Binary::Add | Binary::Wrap64(crate::ir::WrappingOp::Add),
                    expr,
                ) => {
                    let address = self.item(frame, list, at)?;
                    let old = self.load(&address);
                    let increment = self.expr(frame, expr)?;
                    let sum = self.offset(&old, &increment, false);
                    self.store(&address, &sum);
                }
                Statement::If(test, yes, no) => {
                    let condition = self.test(frame, test)?;
                    let [then, other, end] = std::array::from_fn(|_| self.ir.label());
                    self.ir.branch(&condition, &then, &other);
                    self.ir.start(&then);
                    self.suite(&mut frame.clone(), yes)?;
                    self.ir.jump(&end);
                    self.ir.start(&other);
                    self.suite(&mut frame.clone(), no)?;
                    self.ir.jump(&end);
                    self.ir.start(&end);
                }
                Statement::While(test, body, otherwise) if otherwise.is_empty() => {
                    let [head, next, end] = std::array::from_fn(|_| self.ir.label());
                    self.ir.jump(&head);
                    self.ir.start(&head);
                    let condition = self.test(frame, test)?;
                    self.ir.branch(&condition, &next, &end);
                    self.ir.start(&next);
                    self.consume_step();
                    self.suite(&mut frame.clone(), body)?;
                    self.ir.jump(&head);
                    self.ir.start(&end);
                }
                Statement::For {
                    target,
                    args,
                    body,
                    orelse,
                    ..
                } if orelse.is_empty() => {
                    let (first, stop, step) = match args.as_slice() {
                        [end] => ("0".to_owned(), self.expr(frame, end)?, 1),
                        [start, end] => (self.expr(frame, start)?, self.expr(frame, end)?, 1),
                        [start, end, step] => (
                            self.expr(frame, start)?,
                            self.expr(frame, end)?,
                            step.tagged_integer_literal()?,
                        ),
                        _ => return None,
                    };
                    let cmp = match step {
                        1 => "slt",
                        -1 => "sgt",
                        _ => return None,
                    };
                    if let Some(scan) = scan::Scan::recognize(frame, *target, body) {
                        self.scan(frame, scan, &first, &stop, step)?;
                        continue;
                    }
                    let cursor = self.scratch("i64");
                    self.store(&cursor, &first);
                    let [head, next, end] = std::array::from_fn(|_| self.ir.label());
                    self.ir.jump(&head);
                    self.ir.start(&head);
                    let i = self.load(&cursor);
                    let condition = self.ir.instruction(format!("icmp {cmp} i64 {i}, {stop}"));
                    self.ir.branch(&condition, &next, &end);
                    self.ir.start(&next);
                    self.consume_step();
                    let mut nested = frame.clone();
                    self.assign(&mut nested, *target, &i)?;
                    self.suite(&mut nested, body)?;
                    let after = self.ir.instruction(format!("add nsw i64 {i}, {step}"));
                    self.store(&cursor, &after);
                    self.ir.jump(&head);
                    self.ir.start(&end);
                }
                _ => return None,
            }
        }
        Some(())
    }

    /// One freshly allocated repeated integer list per iteration. A direct
    /// producer may fill the list before returning it to the consuming loop.
    fn initialize(&mut self, frame: &mut Frame<'_>, slot: usize, value: &Expr) -> Option<()> {
        if frame.types[slot] != Type::ListInt {
            return None;
        }
        let ExprKind::Binary(Binary::Multiply, x, y, _) = &value.kind else {
            return None;
        };
        let (items, repeat) = match (&x.kind, &y.kind) {
            (ExprKind::List(items), _) => (items, y),
            (_, ExprKind::List(items)) => (items, x),
            _ => return None,
        };
        let [seed] = items.as_slice() else {
            return None;
        };
        let fill = self.expr(frame, seed)?;
        let n = self.expr(frame, repeat)?;
        let fits = self.ir.instruction(format!("icmp ule i64 {n}, {CAPACITY}"));
        self.guard(&fits);
        let cursor = self.scratch("i64");
        self.store(&cursor, "0");
        let [head, next, end] = std::array::from_fn(|_| self.ir.label());
        self.ir.jump(&head);
        self.ir.start(&head);
        let i = self.load(&cursor);
        let within = self.ir.instruction(format!("icmp ult i64 {i}, {n}"));
        self.ir.branch(&within, &next, &end);
        self.ir.start(&next);
        let addr = self
            .ir
            .instruction(format!("getelementptr inbounds i64, ptr %data, i64 {i}"));
        self.store(&addr, &fill);
        let after = self.ir.instruction(format!("add nuw i64 {i}, 1"));
        self.store(&cursor, &after);
        self.ir.jump(&head);
        self.ir.start(&end);
        self.length = n;
        frame.list = Some(slot);
        Some(())
    }

    fn producer(
        &mut self,
        emitter: &Emitter<'_, '_>,
        outer: &mut Frame<'_>,
        slot: usize,
        value: &Expr,
    ) -> Option<()> {
        let ExprKind::Call(id, args) = &value.kind else {
            return self.initialize(outer, slot, value);
        };
        let f = &emitter.module.functions[*id];
        let [
            Statement::Assign(list, constructor),
            body @ ..,
            Statement::Return(result),
        ] = f.body.as_slice()
        else {
            return None;
        };
        if f.returns != Type::ListInt || outer.types[slot] != Type::ListInt {
            return None;
        }
        let mut inner = Frame::new(&f.locals, true);
        self.prepare_frame(&inner)?;
        let values = args
            .values
            .iter()
            .map(|e| self.expr(outer, e))
            .collect::<Option<Vec<_>>>()?;
        for (&param, &index) in f.params.iter().zip(&args.order) {
            self.assign(&mut inner, param, &values[index])?;
        }
        self.initialize(&mut inner, *list, constructor)?;
        self.suite(&mut inner, body)?;
        if !inner.is_list(result) {
            return None;
        }
        outer.list = Some(slot);
        Some(())
    }

    fn build(
        emitter: &Emitter<'_, '_>,
        body: &[Statement],
        target: usize,
    ) -> Option<(Self, usize, bool)> {
        let crate::reductions::ListExtremum {
            slot,
            list,
            work,
            best,
            minimum,
            candidate,
        } = crate::reductions::list_extremum(body)?;
        if emitter.locals[best] != Type::Int
            || best == target
            || emitter.integer_loop_reads.is_empty()
        {
            return None;
        }
        let mut writes = BTreeSet::new();
        ir::walk_writes(&body[..body.len() - 1], |slot, _| {
            writes.insert(slot);
        });
        if writes.contains(&best) || writes.contains(&target) {
            return None;
        }
        // No scalar or list produced by an iteration may be observed after
        // the loop, including from exception handlers or loop-else suites.
        let mut reads = vec![0; emitter.locals.len()];
        ir::walk_expressions(body, &mut |e| {
            if let ExprKind::Local(i) = e.kind {
                reads[i] += 1;
            }
        });
        if writes
            .iter()
            .any(|&i| reads[i] != emitter.integer_loop_reads[i])
        {
            return None;
        }
        writes.insert(best);
        let mut worker = Self {
            ir: FunctionBody::new("entry", "retry"),
            captures: BTreeMap::new(),
            writes,
            length: String::new(),
            factorials: false,
            reciprocals: false,
        };
        let mut frame = Frame::new(&emitter.locals, false);
        worker.prepare_frame(&frame)?;
        worker
            .ir
            .entry_slot("%data", format!("[{CAPACITY} x i64]"), None);
        worker.ir.entry_slot("%fuel", "i64", None);
        worker.ir.entry_slot("%cursor", "i64", Some("%first"));
        worker.ir.entry_slot("%best", "i64", Some("%initial"));
        worker.ir.jump("iteration");
        worker.ir.start("iteration");
        let signal = worker
            .ir
            .instruction("load atomic i8, ptr @imre_signal_tripped monotonic, align 1");
        let running = worker.ir.instruction(format!("icmp eq i8 {signal}, 0"));
        worker.guard(&running);
        worker.store("%fuel", "65536");
        let i = worker.load("%cursor");
        worker.assign(&mut frame, target, &i)?;
        worker.producer(emitter, &mut frame, slot, list)?;
        worker.suite(&mut frame, work)?;
        let value = worker.expr(&mut frame, candidate)?;
        let current = worker.load("%best");
        let cmp = if minimum { "slt" } else { "sgt" };
        let better = worker
            .ir
            .instruction(format!("icmp {cmp} i64 {value}, {current}"));
        let next = worker
            .ir
            .instruction(format!("select i1 {better}, i64 {value}, i64 {current}"));
        worker.store("%best", &next);
        let after = worker.ir.instruction(format!("add nsw i64 {i}, 1"));
        worker.store("%cursor", &after);
        let more = worker.ir.instruction(format!("icmp slt i64 {after}, %end"));
        worker.ir.branch(&more, "iteration", "done");
        worker.ir.start("done");
        worker.ir.end(format!("ret i64 {next}"));
        worker.ir.start("retry");
        worker.ir.end(format!("ret i64 {RETRY}"));
        Some((worker, best, minimum))
    }
}

impl Emitter<'_, '_> {
    pub(super) fn private_integer_reduction(
        &mut self,
        body: &[Statement],
        target: usize,
        cursor: usize,
        stop: usize,
    ) {
        let Some((worker, best, minimum)) = Worker::build(self, body, target) else {
            return;
        };
        if worker.factorials {
            self.output
                .local_helper("imre_small_factorials", include_str!("small_factorials.ll"));
        }
        if worker.reciprocals {
            self.output
                .local_helper("imre_factorial_reciprocals", &division::table());
        }
        let name = self.output.integer_worker(worker.ir);
        let count = worker.captures.len();
        let inputs = self.entry_alloca(format!("[{} x i64]", count.max(1)));
        let mut tags = "1".to_owned();
        let mut decode = |code: &mut Self, slot| {
            let operand = code.borrow_slot(slot).operand;
            tags = code.instruction(format!("and i64 {tags}, {operand}"));
            code.instruction(format!("ashr i64 {operand}, 1"))
        };
        let first = decode(self, cursor);
        let end = decode(self, stop);
        let seed = decode(self, best);
        for (slot, index) in worker.captures {
            let value = decode(self, slot);
            let at = self.instruction(format!("getelementptr i64, ptr {inputs}, i64 {index}"));
            self.line(format!("store i64 {value}, ptr {at}"));
        }
        let valid = self.instruction(format!("trunc i64 {tags} to i1"));
        let nonempty = self.instruction(format!("icmp slt i64 {first}, {end}"));
        let ready = self.instruction(format!("and i1 {valid}, {nonempty}"));
        let [attempt, publish, resume] = std::array::from_fn(|_| self.label());
        self.branch(&ready, &attempt, &resume);
        self.start(&attempt);
        let result = self.instruction(format!("call i64 @imre_range_extremum(i64 {first}, i64 {end}, i64 {seed}, i1 zeroext {minimum}, ptr {inputs}, i64 {count}, ptr @{name})"));
        let success = self.instruction(format!("icmp ne i64 {result}, {RETRY}"));
        self.body
            .conditional(&success, &publish, &resume, Some(true));
        self.start(&publish);
        let value = self.tag_small(&result);
        self.store(best, &value);
        let last = self.instruction(format!("sub nsw i64 {end}, 1"));
        let index = self.tag_small(&last);
        self.store(target, &index);
        let exhausted = self.tag_small(&end);
        self.store(cursor, &exhausted);
        self.jump(&resume);
        self.start(&resume);
    }
}

#[cfg(test)]
mod tests {
    use crate::{CompileOptions, compile};

    fn lowered(source: &str, plain_native: bool) -> bool {
        let llvm = compile(
            source,
            &CompileOptions {
                plain_native,
                ..CompileOptions::default()
            },
        )
        .unwrap();
        llvm.contains("call i64 @imre_range_extremum(")
    }

    #[test]
    fn only_independent_private_lists_can_run_on_workers() {
        let source = |body: &str, output: &str| {
            format!(
                "def score(n: int, w: int) -> int:\n    result = 0\n    acc = 0\n    for i in range(n):\n        cells = [0] * w\n        cells[0] = i\n        {body}\n        result = max(result, acc)\n    return {output}\n"
            )
        };
        let supported = source("acc = cells[0] + 1", "result");
        assert!(lowered(&supported, false));
        assert!(!lowered(&supported, true));
        for (body, output) in [
            ("acc = acc + 1", "result"),
            ("acc = cells[0] + result", "result"),
            ("acc = cells[0]", "result + acc"),
            ("acc = cells[0]\n        print(i)", "result"),
            ("acc = cells[0]\n        cells.append(i)", "result"),
            ("if i:\n            acc = cells[0]", "result"),
        ] {
            assert!(!lowered(&source(body, output), false), "{body}, {output}");
        }
    }

    #[test]
    fn scans_require_a_disjoint_interval_and_divisors_need_a_reaching_definition() {
        let source = include_str!("../../../../tests/fixtures/primitives/private_scans.py");
        let llvm = compile(source, &CompileOptions::default()).unwrap();
        let workers: Vec<_> = llvm
            .split("define internal i64 @int_reduce_")
            .skip(1)
            .map(|body| body.split_once("\n}").unwrap().0)
            .collect();
        assert_eq!(workers.len(), 4);
        for body in &workers[..2] {
            assert!(body.contains("sub nuw i64"), "{body}");
            assert!(body.contains("select i1"), "{body}");
        }
        let mut wrapping = CompileOptions::default();
        wrapping.policy.integers = crate::IntegerSemantics::Wrap64;
        let wrapped = compile(source, &wrapping).unwrap();
        let mut scans = wrapped.split("define internal i64 @int_reduce_").skip(1);
        for checked in &workers[..2] {
            let (body, _) = scans.next().unwrap().split_once("\n}").unwrap();
            assert_eq!(
                *checked, body,
                "a bounded private scan must share the same worker"
            );
        }
        assert!(workers[2].contains("@imre_factorial_reciprocals"));
        assert!(!workers[2].contains("udiv i64"));
        assert!(!workers[2].contains("urem i64"));
        // The first use is straight-line. A conditional assignment between
        // the two uses invalidates the old divisor on the join edge.
        assert!(workers[3].contains("@imre_factorial_reciprocals"));
        assert!(workers[3].contains("udiv i64"));
    }

    #[test]
    fn worker_producer_keeps_original_exception_path() {
        let source = include_str!("../../../../tests/fixtures/primitives/private_reduction.py");
        let mut wrapping = CompileOptions::default();
        wrapping.policy.integers = crate::IntegerSemantics::Wrap64;
        let wrapped = compile(source, &wrapping).unwrap();
        assert!(wrapped.contains("define internal i64 @int_reduce_"));
        assert!(wrapped.contains("call ptr @fn_0("));
        let llvm = compile(source, &CompileOptions::default()).unwrap();
        assert!(llvm.contains("define internal i64 @int_reduce_"));
        let score = llvm
            .split("define internal i64 @fn_1(")
            .nth(1)
            .unwrap()
            .split("\n}")
            .next()
            .unwrap();
        assert!(score.contains("call i64 @imre_range_extremum("));
        assert!(llvm.contains("call ptr @fn_0("));
    }
}
