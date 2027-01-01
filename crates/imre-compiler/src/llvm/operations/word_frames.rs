//! Select a native signed-word calling convention on the final typed IR.
//!
//! Only scalar frames admitted by the same closure proof can exchange
//! untagged words. The usual entry point remains available to callbacks,
//! adapters and separately emitted code. No raw word is ever an owned Value.
use super::{Emitter, Expr, ExprKind, Statement, Type, UnaryOp, join};
use crate::ir::{Builtin, CallArgs, Compare};
use crate::llvm::{LoopTarget, NativeLoop};

impl Emitter<'_, '_> {
    pub(super) fn word_call(&mut self, id: usize, args: &CallArgs) -> String {
        // Materialize each argument before evaluating the next, including
        // calls whose later arguments overwrite an earlier borrowed value.
        let values: Vec<_> = args
            .values
            .iter()
            .map(|input| self.word_operand(input))
            .collect();
        let ordered = args
            .order
            .iter()
            .map(|&i| format!("i64 {}", values[i]))
            .collect::<Vec<_>>()
            .join(", ");
        let origin = args.site.fixed();
        self.warning_position(origin);
        let name = self.output.word_function_ref(self.module, id);
        let returns = self.module.functions[id].returns.llvm();
        let value = self.instruction(format!("call {returns} @{name}({ordered})"));
        if self.effects.may_raise(id) {
            self.check_error_at(origin);
        }
        value
    }

    /// All but the last test may short-circuit. A comparison chain keeps
    /// the middle operand in SSA and evaluates it exactly once.
    fn word_tests(
        &mut self,
        and: bool,
        n: usize,
        mut test: impl FnMut(&mut Self, usize) -> String,
    ) -> String {
        let mut join = super::ValueJoin::default();
        let done = self.label();
        for i in 0..n - 1 {
            let bit = test(self, i);
            let next = self.label();
            let stop = self.label();
            if and {
                self.branch(&bit, &next, &stop);
            } else {
                self.branch(&bit, &stop, &next);
            }
            self.start(&stop);
            join.jump(
                &mut self.body,
                &done,
                super::Value::condition((!and).to_string()),
            );
            self.start(&next);
        }
        let bit = test(self, n - 1);
        join.jump(&mut self.body, &done, super::Value::condition(bit));
        self.start(&done);
        join.finish(&mut self.body).unwrap().operand
    }

    fn word_test(&mut self, expr: &Expr) -> String {
        match &expr.kind {
            ExprKind::Bool(value) => value.to_string(),
            ExprKind::Local(slot) if expr.ty == Type::Bool => {
                self.instruction(format!("load i1, ptr %local{slot}"))
            }
            ExprKind::Call(id, args) if expr.ty == Type::Bool => self.word_call(*id, args),
            ExprKind::Boolean(and, values) => {
                self.word_tests(*and, values.len(), |e, i| e.word_test(&values[i]))
            }
            ExprKind::Compare(values, ops) if ops.len() > 1 => {
                let mut left = self.word_operand(&values[0]);
                self.word_tests(true, ops.len(), |e, i| {
                    let op = Compare::from_operator(ops[i]).unwrap().signed_predicate();
                    let right = e.word_operand(&values[i + 1]);
                    let bit = e.instruction(format!("icmp {op} i64 {left}, {right}"));
                    left = right;
                    bit
                })
            }
            ExprKind::Compare(values, ops) => {
                let op = Compare::from_operator(ops[0]).unwrap();
                self.word_comparison(&values[0], &values[1], op)
                    .unwrap()
                    .operand
            }
            ExprKind::Unary(UnaryOp::Not, input) => {
                let bit = self.word_test(input);
                self.instruction(format!("xor i1 {bit}, true"))
            }
            ExprKind::Builtin(Builtin::Bool, args) => self.word_test(&args[0]),
            ExprKind::None => "false".to_owned(),
            _ => {
                let n = self.word_operand(expr);
                self.instruction(format!("icmp ne i64 {n}, 0"))
            }
        }
    }

    fn scalar_word_branch(&mut self, test: &Expr, yes: &str, no: &str) {
        let bit = self.word_test(test);
        self.branch(&bit, yes, no);
    }

    pub(super) fn word_select(&mut self, test: &Expr, yes: &Expr, no: &Expr) -> String {
        let mut arms = Vec::with_capacity(2);
        join::choose(
            self,
            Self::body,
            [(Some(test), yes), (None, no)],
            Self::scalar_word_branch,
            |e, value| {
                let word = e.word_operand(value);
                arms.push(format!("[{word}, %{}]", e.body.current));
            },
        );
        self.instruction(format!("phi i64 {}", arms.join(", ")))
    }

    fn array_address(&mut self, list: &Expr, index: &Expr, assignment: bool) -> String {
        let slot = crate::policy::arrays::receiver(list).unwrap();
        let len = self.word_functions.arrays(self.word_frame_id)[slot];
        let raw = self.word_operand(index);
        self.checked_word_address(&format!("%local{slot}"), &len.to_string(), &raw, assignment)
    }

    /// Stack arrays and stable list views both use signed Python
    /// subscripts. Normalize negatives before the unsigned bounds check,
    /// including i64::MIN. Only the failing edge needs a tagged diagnostic.
    pub(in crate::llvm) fn checked_word_address(
        &mut self,
        data: &str,
        len: &str,
        raw: &str,
        assignment: bool,
    ) -> String {
        let negative = self.instruction(format!("icmp slt i64 {raw}, 0"));
        let offset = self.instruction(format!("select i1 {negative}, i64 {len}, i64 0"));
        let at = self.instruction(format!("add i64 {raw}, {offset}"));
        let valid = self.instruction(format!("icmp ult i64 {at}, {len}"));
        let (ok, bad) = (self.label(), self.label());
        self.body.conditional(&valid, &ok, &bad, Some(true));
        self.start(&bad);
        let value = self.encode_i64(raw);
        self.line(format!(
            "call void @imre_list_index_error(i64 {}, i32 {})",
            value.operand,
            u32::from(assignment)
        ));
        self.release(&value);
        self.propagate_pending(None);
        self.start(&ok);
        self.instruction(format!("getelementptr inbounds i64, ptr {data}, i64 {at}"))
    }

    pub(super) fn word_array_read(&mut self, op: &Builtin, list: &Expr, index: &Expr) -> String {
        let address = self.at_builtin_origin(op, |e| e.array_address(list, index, false));
        self.instruction(format!("load i64, ptr {address}"))
    }

    pub(in crate::llvm) fn word_block(&mut self, body: &[Statement]) {
        for stmt in body {
            if self.body.terminated {
                break;
            }
            match stmt {
                Statement::Scope { body, .. } => {
                    // The IR verifier confines the scratch slots to the scope.
                    // Neither scalar type needs cleanup on normal or abrupt exits.
                    self.word_block(body);
                }
                Statement::Assign(
                    slot,
                    Expr {
                        kind: ExprKind::List(items),
                        ..
                    },
                ) => {
                    for (index, item) in items.iter().enumerate() {
                        let word = self.word_operand(item);
                        let address = self.instruction(format!(
                            "getelementptr inbounds i64, ptr %local{slot}, i64 {index}"
                        ));
                        self.line(format!("store i64 {word}, ptr {address}"));
                    }
                }
                Statement::SetItem(_, list, index, rhs) => {
                    let word = self.word_operand(rhs);
                    let address = self.array_address(list, index, true);
                    self.line(format!("store i64 {word}, ptr {address}"));
                }
                Statement::AugmentItem(list, index, op, rhs) => {
                    // The element read (including its possible IndexError)
                    // precedes the RHS of an augmented assignment.
                    let address = self.array_address(list, index, false);
                    let old = self.instruction(format!("load i64, ptr {address}"));
                    let right = self.word_operand(rhs);
                    let word = self.word_operator(*op, &old, &right);
                    self.line(format!("store i64 {word}, ptr {address}"));
                }
                Statement::Assign(slot, expr) if expr.ty == Type::Bool => {
                    let bit = self.word_test(expr);
                    self.line(format!("store i1 {bit}, ptr %local{slot}"));
                }
                Statement::Assign(slot, expr) => {
                    let value = self.word_operand(expr);
                    self.line(format!("store i64 {value}, ptr %local{slot}"));
                }
                Statement::For {
                    target,
                    cursor,
                    stop,
                    step,
                    args,
                    body,
                    orelse,
                } => {
                    self.range_loop(false, [*target, *cursor, *stop, *step], args, body, orelse);
                }
                Statement::Return(expr) if expr.ty == Type::Bool => {
                    let bit = self.word_test(expr);
                    self.line(format!("store i1 {bit}, ptr %function_return"));
                    self.jump(&self.return_exit.clone());
                }
                Statement::Return(expr) => {
                    let value = self.word_operand(expr);
                    self.line(format!("store i64 {value}, ptr %function_return"));
                    self.jump(&self.return_exit.clone());
                }
                Statement::Clear(slot) => self.line(format!(
                    "store {} 0, ptr %local{slot}",
                    self.locals[*slot].llvm()
                )),
                Statement::Move(target, source) => {
                    let ty = self.locals[*source].llvm();
                    let n = self.instruction(format!("load {ty}, ptr %local{source}"));
                    self.line(format!("store {ty} 0, ptr %local{source}"));
                    self.line(format!("store {ty} {n}, ptr %local{target}"));
                }
                Statement::Break | Statement::Continue | Statement::Exhaust => {
                    self.loop_transfer(stmt)
                }
                Statement::If(test, yes, no) => join::choose(
                    self,
                    Self::body,
                    [(Some(test), yes.as_slice()), (None, no.as_slice())],
                    Self::scalar_word_branch,
                    Self::word_block,
                ),
                Statement::While(test, body, otherwise) => self.loop_region(
                    |e, edges| e.jump_open(&edges.step),
                    |e, yes, no| {
                        e.check_interrupt();
                        e.scalar_word_branch(test, yes, no);
                    },
                    |e, edges, ()| {
                        e.loops.push(NativeLoop {
                            target: LoopTarget {
                                edges: edges.clone(),
                                cleanup_depth: e.cleanups.len(),
                            },
                            raw_subtotal: None,
                        });
                        e.word_block(body);
                        e.loops.pop();
                    },
                    (!otherwise.is_empty()).then_some(|e: &mut Self| e.word_block(otherwise)),
                ),
                _ => unreachable!("unplanned statement in signed-word frame"),
            }
        }
    }
}
