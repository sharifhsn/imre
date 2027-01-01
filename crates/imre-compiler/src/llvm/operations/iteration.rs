//! Emit loops, scoped slots, and item updates.
use super::{Expr, ExprKind, Statement, Value};
use crate::ir::{self, Binary, Builtin, Compare, ItemOrder, Type};
use crate::llvm::{Emitter, LoopTarget, NativeLoop, read_only_integer, small};

#[derive(Clone)]
pub(crate) struct LoopEdges {
    pub(crate) step: String,
    pub(crate) exhausted: String,
    pub(crate) done: String,
}

impl Emitter<'_, '_> {
    /// Wire the test, body, exhaustion and break edges of a loop.
    pub(super) fn loop_region<T>(
        &mut self,
        enter: impl FnOnce(&mut Self, &LoopEdges),
        test: impl FnOnce(&mut Self, &str, &str) -> T,
        body: impl FnOnce(&mut Self, &LoopEdges, T),
        otherwise: Option<impl FnOnce(&mut Self)>,
    ) {
        let step = self.label();
        let body_label = self.label();
        let done = self.label();
        let exhausted = if otherwise.is_some() {
            self.label()
        } else {
            done.clone()
        };
        let edges = LoopEdges {
            step,
            exhausted,
            done,
        };
        enter(self, &edges);
        self.body.start(&edges.step);
        let item = test(self, &body_label, &edges.exhausted);
        self.body.start(&body_label);
        body(self, &edges, item);
        self.jump_open(&edges.step);
        if let Some(emit_else) = otherwise {
            self.body.start(&edges.exhausted);
            emit_else(self);
            self.jump_open(&edges.done);
        }
        self.body.start(&edges.done);
    }

    pub(in crate::llvm) fn range_loop(
        &mut self,
        small_cursor: bool,
        [target, cursor, stop, step]: [usize; 4],
        args: &[Expr],
        body: &[Statement],
        orelse: &[Statement],
    ) {
        let unit_step = match args {
            [_] | [_, _] => true,
            [_, _, step] => matches!(&step.kind, ExprKind::Int(n) if n == "1"),
            _ => false,
        };
        // The visible target and the three private loop slots follow the
        // caller's representation. The hidden cursor stays independent.
        let (args, words, zero) = if self.word_frame {
            let mut values = args.iter().map(|arg| self.word_operand(arg));
            let first = values.next().expect("range stop");
            let (start, limit) = match values.next() {
                Some(stop) => (first, stop),
                None => ("0".to_owned(), first),
            };
            let stride = values.next().unwrap_or_else(|| "1".to_owned());
            let zero = self.instruction(format!("icmp eq i64 {stride}, 0"));
            (Vec::new(), Some([start, limit, stride]), zero)
        } else {
            let mut args = args.iter().map(|arg| self.expr(arg)).collect::<Vec<_>>();
            if args.len() == 1 {
                args.insert(0, small(0));
            }
            if args.len() == 2 {
                args.push(small(1));
            }
            for (slot, value) in [cursor, stop, step].into_iter().zip(&args) {
                self.store(slot, value);
            }
            let zero = self.compare(Compare::Equal, &args[2], &small(0));
            (args, None, zero.operand)
        };
        let [fail, condition, body_label, increment, end] = std::array::from_fn(|_| self.label());
        let exhausted = if orelse.is_empty() {
            end.clone()
        } else {
            self.label()
        };
        if !self.plain_native && !self.word_frame {
            if let Some(table) =
                crate::ranges::distinct_range_keys(body, target, &self.module.functions)
            {
                self.reserve_range_keys(table, &args);
                if unit_step {
                    self.fill_range_keys(body, table, target, cursor, stop);
                }
            }
            self.uniform_append(body, &args, target, cursor, &exhausted);
            if unit_step {
                self.uniform_indexed_sum(body, target, cursor, &args, &exhausted);
                self.private_integer_reduction(body, target, cursor, stop);
                self.repeated_indexed_add(body, target, cursor, stop);
            }
        }
        // A Python range is a sequence of mathematical offsets, even when
        // its three inputs and all observable elements are signed words. A
        // positive step past MAX (or a negative step past MIN) has necessarily
        // crossed every possible stop. Wrapping that *hidden* cursor and
        // comparing it again could turn a finite range into an infinite loop.
        let machine = self.module.policy.wraps_integers() && !small_cursor;
        let raw = if machine {
            let [initial, limit, stride] = words.unwrap_or_else(|| {
                [cursor, stop, step].map(|slot| {
                    let value = self.borrow_slot(slot);
                    self.decode_i64(&value)
                })
            });
            let slot = self.entry_alloca("i64");
            self.line(format!("store i64 {initial}, ptr {slot}"));
            Some((slot, limit, stride))
        } else {
            None
        };
        self.branch(&zero, &fail, &condition);
        self.start(&fail);
        self.checked_line("call void @imre_range_step_zero()");
        self.body.end("unreachable");
        self.start(&condition);
        self.check_interrupt();
        let mut local_word = false;
        if let Some((slot, limit, stride)) = &raw {
            let cur = self.instruction(format!("load i64, ptr {slot}"));
            let positive = self.instruction(format!("icmp sgt i64 {stride}, 0"));
            let below = self.instruction(format!("icmp slt i64 {cur}, {limit}"));
            let above = self.instruction(format!("icmp sgt i64 {cur}, {limit}"));
            let test = self.instruction(format!("select i1 {positive}, i1 {below}, i1 {above}"));
            self.branch(&test, &body_label, &exhausted);
            self.start(&body_label);
            if self.word_frame {
                self.line(format!("store i64 {cur}, ptr %local{target}"));
            } else {
                let visible = self.encode_i64(&cur);
                self.store(target, &visible);
                // Rebinding the visible loop variable must not change the cursor.
                // In its absence, the same raw SSA value dominates the whole body.
                let mut written = false;
                ir::walk_writes(body, |slot, _| written |= slot == target);
                if !written && !self.plain_native {
                    self.word_indices.push((target, cur));
                    local_word = true;
                }
            }
        } else {
            let mut current = self.borrow_slot(cursor);
            current.small_integer |= small_cursor;
            let mut stop_value = self.borrow_slot(stop);
            stop_value.small_integer |= args[1].small_integer;
            let mut step_value = self.borrow_slot(step);
            step_value.small_integer |= args[2].small_integer;
            let positive = self.compare(Compare::Greater, &step_value, &small(0));
            let below = self.compare(Compare::Less, &current, &stop_value);
            let above = self.compare(Compare::Greater, &current, &stop_value);
            let test = self.instruction(format!(
                "select i1 {}, i1 {}, i1 {}",
                positive.operand, below.operand, above.operand
            ));
            self.branch(&test, &body_label, &exhausted);
            self.start(&body_label);
            if !self.plain_native {
                self.advance_affine(body, target, cursor, stop, (!unit_step).then_some(step));
                if unit_step {
                    self.advance_scalar_sum(body, Some([target, cursor, stop]));
                }
            }
            let current = self.load(cursor, small_cursor);
            self.store(target, &current);
        }
        self.loops.push(NativeLoop {
            target: LoopTarget {
                edges: LoopEdges {
                    step: increment.clone(),
                    exhausted: exhausted.clone(),
                    done: end.clone(),
                },
                cleanup_depth: self.cleanups.len(),
            },
            raw_subtotal: None,
        });
        self.block(body);
        if local_word {
            self.word_indices.pop();
        }
        self.loops.pop();
        if !self.body.terminated {
            if raw.is_none() && unit_step && !self.plain_native {
                self.batch_modular_writes(body, target, cursor, stop);
                if small_cursor {
                    self.masked_recurrence(body, target, cursor, stop);
                }
            }
            self.jump(&increment);
        }
        self.start(&increment);
        if let Some((slot, _, stride)) = raw {
            let cur = self.instruction(format!("load i64, ptr {slot}"));
            if unit_step {
                // cur < limit <= i64::MAX
                let next = self.instruction(format!("add i64 {cur}, 1"));
                self.line(format!("store i64 {next}, ptr {slot}"));
                self.jump(&condition);
            } else {
                let pair = self.instruction(format!(
                    "call {{ i64, i1 }} @llvm.sadd.with.overflow.i64(i64 {cur}, i64 {stride})"
                ));
                let next = self.instruction(format!("extractvalue {{ i64, i1 }} {pair}, 0"));
                let past = self.instruction(format!("extractvalue {{ i64, i1 }} {pair}, 1"));
                self.line(format!("store i64 {next}, ptr {slot}"));
                self.branch(&past, &exhausted, &condition);
            }
        } else {
            let mut current = self.borrow_slot(cursor);
            current.small_integer |= small_cursor;
            let mut step_value = self.borrow_slot(step);
            step_value.small_integer |= args[2].small_integer;
            let next = if small_cursor {
                self.small_binary(Binary::Add, &current, &step_value, false, None)
            } else {
                self.binary(Binary::Add, &current, &step_value)
            };
            self.store(cursor, &next);
            self.jump(&condition);
        }
        if !orelse.is_empty() {
            self.start(&exhausted);
            self.block(orelse);
            if !self.body.terminated {
                self.jump(&end);
            }
        }
        self.start(&end);
    }

    pub(super) fn scoped_suite(&mut self, statements: &[Statement], clear: &[usize]) {
        if !self.plain_native
            && (self.sorted_set_loop(statements, clear, None)
                || self.split_histogram(statements, clear))
        {
            return;
        }
        let swapped = if self.plain_native {
            None
        } else {
            self.swap_int_items(statements, clear)
        };
        self.push_slot_cleanup(clear);
        self.emit_block(statements);
        self.finish_scope(clear);
        if let Some(done) = swapped {
            self.jump_open(&done);
            self.start(&done);
        }
    }

    pub(super) fn finish_scope(&mut self, clear: &[usize]) {
        self.cleanups.pop();
        if !self.body.terminated {
            self.clear_slots(clear);
        }
    }

    /// A forward loop's private sorted list is observed only by its length
    /// and element reads. Small keys fit on the stack. Otherwise the ordinary
    /// list slot owns the snapshot through every normal and abrupt loop exit.
    fn sorted_set_loop(
        &mut self,
        statements: &[Statement],
        clear: &[usize],
        guard: Option<&Expr>,
    ) -> bool {
        let [
            Statement::Assign(slot, sorted),
            Statement::Assign(index, zero),
            Statement::While(test, body, otherwise),
        ] = statements
        else {
            return false;
        };
        let ExprKind::Builtin(Builtin::SortedIntSet, inputs) = &sorted.kind else {
            return false;
        };
        let [
            Statement::Assign(target, item),
            Statement::Assign(step, next),
            tail @ ..,
        ] = body.as_slice()
        else {
            return false;
        };
        let ExprKind::Builtin(Builtin::ListGet(None), args) = &item.kind else {
            return false;
        };
        if clear != [*slot, *index]
            || zero.tagged_integer_literal() != Some(0)
            || !test.tests_index_before_len(*slot, *index)
            || !matches!(args[0].kind, ExprKind::Local(s) if s == *slot)
            || !matches!(args[1].kind, ExprKind::Local(s) if s == *index)
            || step != index
            || next.local_integer_offset() != Some((*index, 1))
            || self.borrowed_locals[*target]
            || clear.contains(target)
        {
            return false;
        }
        // Both slots belong to the scope. No other operation may access
        // their contents, including an explicit transfer to a user local.
        let mut private = true;
        for suite in [tail, otherwise] {
            ir::walk_expressions(suite, &mut |e| {
                private &= !matches!(e.kind, ExprKind::Local(i) if clear.contains(&i));
            });
        }
        ir::walk_writes(tail, |i, _| private &= !clear.contains(&i));
        if !private {
            return false;
        }
        let mut absent = None;
        let probe = if let Some(guard) = guard {
            let Some(value) = self.guarded_bucket(guard, &inputs[0]) else {
                return false;
            };
            let hit = self.instruction(format!("icmp ne ptr {}, null", value.operand));
            let present = self.label();
            let end = self.label();
            self.branch(&hit, &present, &end);
            self.start(&present);
            absent = Some(end);
            Some(super::Operand {
                value,
                ownership: super::Ownership::Borrowed,
            })
        } else {
            None
        };
        self.push_slot_cleanup(clear);
        // Snapshot the bucket before the loop can replace or delete its owner.
        let source = probe.unwrap_or_else(|| self.operand(&inputs[0]));
        self.clear_slots(&[*slot]);
        let pair = self.entry_alloca("[2 x i64]");
        let length = self.entry_alloca("i64");
        let data = self.checked_pointer(format!(
            "call ptr @imre_set_sorted_snapshot(ptr {}, ptr {pair}, ptr {length}, ptr %local{slot})",
            source.value.operand
        ));
        self.release_operand(&source);
        let len = self.instruction(format!("load i64, ptr {length}"));
        let cursor = self.entry_alloca("i64");
        self.line(format!("store i64 0, ptr {cursor}"));
        self.loop_region(
            |this, edges| this.jump_open(&edges.step),
            |this, yes, no| {
                this.check_interrupt();
                let at = this.instruction(format!("load i64, ptr {cursor}"));
                let more = this.instruction(format!("icmp ult i64 {at}, {len}"));
                this.branch(&more, yes, no);
                at
            },
            |this, edges, at| {
                let word = this.load_list_word(&data, &at);
                let value = this.decode_word(word, Type::Int);
                this.retain(&value);
                this.store(*target, &value);
                let next = this.instruction(format!("add nuw i64 {at}, 1"));
                this.line(format!("store i64 {next}, ptr {cursor}"));
                this.loops.push(NativeLoop {
                    target: LoopTarget {
                        edges: edges.clone(),
                        cleanup_depth: this.cleanups.len(),
                    },
                    raw_subtotal: None,
                });
                this.emit_block(tail);
                this.loops.pop();
            },
            (!otherwise.is_empty()).then_some(|this: &mut Self| this.emit_block(otherwise)),
        );
        self.finish_scope(clear);
        if let Some(absent) = absent {
            self.jump_open(&absent);
            self.start(&absent);
        }
        true
    }

    pub(super) fn scoped_expression(
        &mut self,
        statements: &[Statement],
        value: &Expr,
        clear: &[usize],
    ) -> Value {
        self.push_slot_cleanup(clear);
        if !self.plain_native && self.filtered_message(statements, value, clear) {
            self.cleanups.pop();
            self.clear_slots(clear);
            return crate::llvm::none();
        }
        self.emit_block(statements);
        if let ExprKind::Local(slot) = value.kind
            && let Some((&first, rest)) = clear.split_first()
            && slot == first
            && self.owns_slot(slot)
        {
            self.cleanups.pop();
            let result = self.take_slot(slot);
            self.clear_slots(rest);
            return result;
        }
        let result = self.expr(value);
        self.cleanups.pop();
        self.clear_slots(clear);
        result
    }

    pub(super) fn while_suite(
        &mut self,
        stmt: &Statement,
        test: &Expr,
        body: &[Statement],
        otherwise: &[Statement],
    ) {
        if crate::ir::control::boolean_literal(test) == Some(false) {
            self.emit_block(otherwise);
            return;
        }
        if !self.plain_native
            && let Some((table, start, stop, step)) =
                crate::ranges::counted_while_keys(test, body, &self.module.functions)
        {
            let bound = match stop.kind {
                ExprKind::Local(slot) => self.borrow_slot(slot),
                _ => small(stop.tagged_integer_literal().unwrap()),
            };
            let args = [self.borrow_slot(start), bound, small(step)];
            self.reserve_range_keys(table, &args);
        }
        let lengths = self.snapshot_loop_lengths(stmt);
        let buffers = self.int_buffer_loop(stmt);
        let raw_subtotal = self.raw_subtotal(body);
        if !self.plain_native && raw_subtotal.is_none() {
            self.indexed_prefix(test, body);
            self.sift_prefix(test, body);
        }
        self.loop_region(
            |this, edges| {
                if !this.plain_native
                    && this.struct_run_loop(test, body, &edges.step, &edges.exhausted)
                {
                    return;
                }
                this.jump_open(&edges.step);
            },
            |this, yes, no| {
                this.check_interrupt();
                if let Some(bit) = this.contiguous_sum_condition(test, raw_subtotal.is_some()) {
                    this.branch(&bit, yes, no);
                } else {
                    this.branch_condition(test, yes, no);
                }
            },
            |this, edges, ()| {
                if !this.plain_native {
                    if crate::ir::control::boolean_literal(test) == Some(true) {
                        this.advance_scalar_sum(body, None);
                    }
                    this.histogram_prefix(test, body, &edges.step);
                }
                this.loops.push(NativeLoop {
                    target: LoopTarget {
                        edges: edges.clone(),
                        cleanup_depth: this.cleanups.len(),
                    },
                    raw_subtotal: raw_subtotal.clone(),
                });
                this.emit_block(body);
                this.loops.pop();
                if !this.plain_native && !this.body.terminated {
                    this.masked_bytes(test, body);
                }
            },
            (!otherwise.is_empty()).then_some(|this: &mut Self| this.emit_block(otherwise)),
        );
        self.length_snapshots = lengths;
        self.int_buffers = buffers;
    }

    pub(in crate::llvm) fn loop_transfer(&mut self, statement: &Statement) {
        let target = &self.loops.last().expect("loop transfer").target;
        let label = match statement {
            Statement::Break => &target.edges.done,
            Statement::Continue => &target.edges.step,
            Statement::Exhaust => &target.edges.exhausted,
            _ => unreachable!("loop transfer"),
        }
        .clone();
        let depth = target.cleanup_depth;
        self.jump_from_regions(label, depth);
    }

    pub(super) fn augment_item(&mut self, table: &Expr, key: &Expr, op: Binary, rhs: &Expr) {
        if self.int_buffer_update(table, key, op, rhs) {
            return;
        }
        let nonnegative = self.nonnegative_index(key);
        // An augmented assignment evaluates its RHS while the target is
        // live. Either the index or the RHS could remove its last owner.
        let table = if self.can_borrow_int_list(table, key) && read_only_integer(rhs) {
            self.immediate_receiver(table)
        } else {
            self.operand(table)
        };
        let key = self.operand(key);
        if !self.plain_native && self.accumulate_int_item(&table.value, &key.value, op, rhs) {
            self.release_operand(&key);
            self.release_operand(&table);
            return;
        }
        // The RHS can replace the entry or raise. Keep the target and its old value
        // in their original representation until the in-place result has been stored.
        let ty = table.value.ty;
        let element = self
            .module
            .types
            .indexed_element(ty)
            .or_else(|| self.module.types.mapping(ty).map(|(_, value)| value))
            .unwrap();
        let old = self.get_item(&table.value, &key.value, element, nonnegative);
        let right = self.operand(rhs);
        let value = self.binary(op, &old, &right.value);
        self.set_item(&table.value, &key.value, &value, nonnegative);
        self.release(&value);
        self.release_operand(&right);
        self.release(&old);
        self.release_operand(&key);
        self.release_operand(&table);
    }

    pub(super) fn store_item(&mut self, order: ItemOrder, table: &Expr, key: &Expr, value: &Expr) {
        if !self.plain_native
            && (self.copy_item(table, key, value)
                || (order == ItemOrder::Assignment
                    && self.accumulate_default_item(table, key, value)))
        {
            return;
        }
        let moved = if !self.plain_native && order == ItemOrder::Assignment {
            self.try_move_add(table, key, value)
        } else {
            None
        };
        let buffer = self.fixed_int_buffer_slot(table);
        let nonnegative = self.nonnegative_index(key);
        let (key, offset) =
            self.view_index(key, buffer.is_some() && order == ItemOrder::Assignment);
        let (list, index, value) =
            if order == ItemOrder::Assignment && self.can_borrow_int_list(table, key) {
                // The RHS runs before we select the list, even if it mutates
                // the target. Only the index must preserve the selected owner.
                let value = self.operand(value);
                (self.immediate_receiver(table), self.operand(key), value)
            } else {
                order.evaluate(table, key, value, |expr| self.operand(expr))
            };
        if let Some(slot) = buffer {
            self.fixed_int_set(slot, &index.value, offset, &value.value);
        } else {
            self.set_item(&list.value, &index.value, &value.value, nonnegative);
        }
        if order == ItemOrder::Assignment
            && self.module.types.mapping(list.value.ty).is_some()
            && self
                .module
                .types
                .may_own_file(value.value.ty, &self.module.class_fields, true)
        {
            // The assignment's stack keeps the RHS alive while the
            // temporary dictionary releases its remaining entries.
            self.release_operand(&list);
            self.release_operand(&index);
            self.release_operand(&value);
        } else {
            self.release_operand(&value);
            self.release_operand(&index);
            self.release_operand(&list);
        }
        if let Some(done) = moved {
            self.jump(&done);
            self.start(&done);
        }
    }

    pub(super) fn conditional_suite(
        &mut self,
        stmt: &Statement,
        test: &Expr,
        yes: &[Statement],
        no: &[Statement],
    ) {
        if !self.plain_native && self.string_dispatch(stmt) {
            return;
        }
        // Select the offset instead of branching on an unpredictable comparison.
        // Only the taken edge needs an immediate old and new value. Adding zero
        // on the other edge preserves even a heap integer's word and ownership.
        let (last, guards) = match &test.kind {
            ExprKind::Boolean(true, terms) => terms.split_last().unwrap(),
            _ => (test, &[][..]),
        };
        if !self.plain_native
            && last.ty == Type::Bool
            && !crate::ir::control::needs_truth_plan(last)
            && no.is_empty()
            && let [Statement::Assign(slot, value)] = yes
            && let Some((source, offset)) = value.local_integer_offset()
            && *slot == source
            && self.locals[*slot] == Type::Int
            && let ExprKind::Binary(_, left, right, ..) = &value.kind
            && [value, left, right]
                .iter()
                .all(|v| self.ranges.integer(v).is_some())
        {
            let done = self.label();
            for guard in guards {
                let next = self.label();
                self.branch_condition(guard, &next, &done);
                self.start(&next);
            }
            let bit = self.test_operand(last);
            let old = self.borrow_slot(*slot);
            let delta = self.instruction(format!("select i1 {bit}, i64 {}, i64 0", offset * 2));
            let next = self.instruction(format!("add nsw i64 {}, {delta}", old.operand));
            self.line(format!("store i64 {next}, ptr %local{slot}"));
            self.jump(&done);
            self.start(&done);
            return;
        }
        if !self.plain_native
            && no.is_empty()
            && matches!(test.kind, ExprKind::Builtin(Builtin::DictContains, _))
            && let [Statement::Scope { body, clear }] = yes
            && self.sorted_set_loop(body, clear, Some(test))
        {
            return;
        }
        if !self.plain_native && self.guarded_read(test, yes, no) {
            return;
        }
        let facts = self.if_facts(test, yes);
        super::join::choose(
            self,
            Self::body,
            [(Some(test), (yes, Some(&facts))), (None, (no, None))],
            |code, test, t, f| {
                if !facts.small_slots.is_empty() || facts.window.is_some() {
                    let bit = code.test_operand(test);
                    code.if_edges(stmt, &bit, &facts, t, f);
                } else if !code.plain_native
                    && test.ty == Type::Bool
                    && matches!(test.kind, ExprKind::Field(..) | ExprKind::Local(_))
                    && matches!(no, [Statement::Raise(_)])
                    && yes.is_empty()
                {
                    // Initialization guards on fixed records are ordinarily
                    // satisfied. Keep the exception path and ownership cleanup
                    // intact, but move cold construction away from hot loads.
                    let bit = code.test_operand(test);
                    code.body().conditional(&bit, t, f, Some(true));
                } else {
                    code.branch_condition(test, t, f);
                }
            },
            |code, (body, facts)| {
                if let Some(facts) = facts {
                    code.enter_if_body(test, facts);
                }
                code.emit_block(body);
                if let Some(facts) = facts {
                    code.leave_if_body(facts);
                }
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use crate::{CompileOptions, compile};

    #[test]
    fn readiness_guard_preserves_the_cold_raise() {
        let source = r#"
class Item:
    def __init__(self, ready: bool):
        self.ready = ready

    def read(self) -> int:
        if self.ready:
            pass
        else:
            raise ValueError("uninitialized")
        return 12

print(Item(True).read())
"#;
        let llvm = compile(source, &CompileOptions::default()).unwrap();
        assert!(llvm.lines().any(|line| line.contains("label %select_yes")
            && line.contains("label %select_no")
            && line.ends_with("!prof !1")));
        assert!(llvm.contains("call void @imre_exception_raise("));
    }

    #[test]
    fn indexed_stores_borrow_only_across_read_only_integer_expressions() {
        let source = include_str!("../../../../../tests/fixtures/primitives/indexed_owners.py");
        let llvm = compile(source, &CompileOptions::default()).unwrap();
        let body = |name| {
            llvm.split_once(name)
                .unwrap()
                .1
                .split_once("\n}")
                .unwrap()
                .0
        };
        let borrow = "call i64 @imre_seq_borrow_checked(";
        // Both stores and both reads of rows[i] in touch.
        let touch = body("@fn_0(");
        assert_eq!(touch.matches(borrow).count(), 4);
        assert!(!touch.contains("call i64 @imre_seq_get"));
        // Only the plain assignment with an effectful RHS selects its
        // target after replace(). Every use in sole_owner needs a copy.
        assert_eq!(body("@fn_2(").matches(borrow).count(), 1);
        assert!(!body("@fn_3(").contains(borrow));
    }
}
